// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Local executable paths are owned by the desktop daemon, never by a remote profile. The
//! Skyshot index is installed by the daemon itself, through the API, for local and remote
//! daemons alike.

mod arcsec;
mod attempt;
mod detect;
mod index;
mod install;
use crate::i18n::tr;
use crate::path_picker::{Kind, Picker};
use crate::theme::components::{Banner, Button, Card, Field, FieldWidth, Severity, status_text};
use crate::ui_preferences::Language;
use attempt::{Attempt, AttemptTask, AttemptUpdate};
use eframe::egui::{self, Align, Layout, RichText};
use ferrosky_app::config;
use ferrosky_client::Client;
use ferrosky_proto::PlateSolver;
use index::{IndexCard, IndexTask, IndexUpdate};
use install::Install;
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Table, value};

/// Solver product names, the same in every language.
const ARCSEC: &str = "Arcsec";
const ASTAP: &str = "ASTAP";
const SKYSHOT: &str = "Skyshot";

#[derive(Clone, Default, PartialEq, Eq)]
struct Draft {
    arcsec: String,
    database: String,
    skyshot: String,
    index: String,
    astap: String,
    extra: [String; 4],
    timeout: String,
}

struct File {
    original: Option<String>,
    draft: Draft,
}

/// A line of the page that can be opened.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Skyshot,
    Astap,
    Arcsec,
}

#[derive(Default)]
pub(super) struct Panel {
    file: Option<File>,
    draft: Draft,
    pending: bool,
    error: Option<String>,
    saved: bool,
    found: Option<Draft>,
    inputs: Inputs,
    message: Option<&'static str>,
    index: IndexCard,
    attempt: Attempt,
    /// Requests to the daemon that wait for their turn.
    waiting: VecDeque<Task>,
    open: Option<Row>,
    /// The last checked draft and what is wrong with it.
    checked: Option<(Draft, Option<String>)>,
}

#[derive(Default)]
struct Inputs {
    pickers: [Picker; 10],
    confirm: bool,
    confirmed_program: String,
}

enum Task {
    Download,
    Read,
    Save(File),
    Detect(Draft),
    Install(Install),
    Index(IndexTask),
    Attempt(AttemptTask),
}

pub(super) struct Request {
    path: Option<PathBuf>,
    client: Option<Client>,
    task: Task,
    language: Language,
}

enum Change {
    Loaded(Box<File>, Draft, bool),
    Detected(Draft),
    Installed(PathBuf),
    Program(PathBuf),
    Index(IndexUpdate),
    Attempt(AttemptUpdate),
}
pub(super) struct Update(Result<Change, String>);

impl Request {
    pub(super) async fn execute(self) -> Update {
        let language = self.language;
        let task = match self.task {
            Task::Index(task) => {
                return Update(match self.client {
                    Some(client) => Ok(Change::Index(task.execute(client).await)),
                    None => Err(language.t("solver-skyshot-connect").to_owned()),
                });
            }
            Task::Attempt(task) => {
                return Update(match self.client {
                    Some(client) => Ok(Change::Attempt(task.execute(client).await)),
                    None => Err(language.t("solver-skyshot-connect").to_owned()),
                });
            }
            task => task,
        };
        let Some(path) = self.path else {
            return Update(Err(language.t("solver-remote-hint").to_owned()));
        };
        let result = match task {
            Task::Download => arcsec::download(path)
                .await
                .map(Change::Program)
                .map_err(|e| tr!(language, "solver-arcsec-download-failed", error = e)),
            Task::Install(install) => tokio::task::spawn_blocking(move || {
                install.run(&path).map(Change::Installed).map_err(|e| {
                    tr!(
                        language,
                        "solver-installation-failed",
                        error = e.to_string()
                    )
                })
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string())),
            Task::Detect(draft) => {
                tokio::task::spawn_blocking(move || Change::Detected(detect::find(&path, &draft)))
                    .await
                    .map_err(|e| e.to_string())
            }
            task @ (Task::Read | Task::Save(_)) => tokio::task::spawn_blocking(move || {
                let save = matches!(task, Task::Save(_));
                if let Task::Save(file) = task {
                    file.save(&path, language)?;
                }
                let file = File::read(&path)?;
                let found = detect::find(&path, &file.draft);
                Ok(Change::Loaded(Box::new(file), found, save))
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string())),
            Task::Index(_) | Task::Attempt(_) => {
                Err(language.t("solver-skyshot-connect").to_owned())
            }
        };
        Update(result)
    }
}
fn read_text(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

impl File {
    fn read(path: &Path) -> Result<Self, String> {
        let original = read_text(path)?;
        let settings = config::load(Some(path))
            .map_err(|error| error.to_string())?
            .platesolve
            .unwrap_or_default();
        let display =
            |path: Option<PathBuf>| path.map_or_default(|path| path.display().to_string());
        let (skyshot, index) = settings
            .skyshot
            .map_or_default(|sky| (display(sky.executable), display(sky.index)));
        Ok(Self {
            original,
            draft: Draft {
                arcsec: display(settings.arcsec),
                database: display(settings.arcsec_database),
                skyshot,
                index,
                astap: display(settings.astap),
                extra: [
                    settings.solve_field,
                    settings.platesolve3,
                    settings.platesolve2,
                    settings.asps,
                ]
                .map(display),
                timeout: settings.timeout_secs.to_string(),
            },
        })
    }

    fn save(self, path: &Path, language: Language) -> Result<(), String> {
        let updated = self
            .draft
            .document(self.original.as_deref().unwrap_or_default(), language)?;
        let part = path.with_extension("toml.part");
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&part).map_err(|error| error.to_string())?;
        let result = (|| {
            file.write_all(updated.as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|error| error.to_string())?;
            drop(file);
            config::load(Some(&part)).map_err(|error| error.to_string())?;
            if read_text(path)? != self.original {
                return Err(language
                    .t("solver-configuration-changed-reload-before")
                    .to_owned());
            }
            fs::rename(&part, path).map_err(|error| error.to_string())
        })();
        if result.is_err() {
            let _ = fs::remove_file(part);
        }
        result
    }
}

impl Draft {
    fn validate(&self, language: Language) -> Result<u32, String> {
        if !cfg!(windows) && self.extra[1..].iter().any(|s| !s.trim().is_empty()) {
            return Err(language.t("solver-requires-windows").into());
        }
        if self.arcsec.trim().is_empty() && !self.database.trim().is_empty() {
            return Err(language.t("solver-arcsec-needed-for-database").into());
        }
        for (name, text, directory) in [
            ("Arcsec", &self.arcsec, false),
            (language.t("solver-arcsec-database"), &self.database, true),
            ("Skyshot", &self.skyshot, false),
            (language.t("solver-skyshot-index"), &self.index, true),
            ("ASTAP", &self.astap, false),
            ("solve-field", &self.extra[0], false),
            ("PlateSolve3", &self.extra[1], false),
            ("PlateSolve2", &self.extra[2], false),
            ("All Sky Plate Solver", &self.extra[3], false),
        ] {
            let path = Path::new(text.trim());
            if !path.as_os_str().is_empty()
                && (!path.is_absolute()
                    || !(if directory {
                        path.is_dir()
                    } else {
                        detect::program(path)
                    }))
            {
                return Err(if directory {
                    tr!(language, "solver-path-not-folder", name = name)
                } else {
                    tr!(language, "solver-path-not-program", name = name)
                });
            }
        }
        if !self.index.trim().is_empty() && !detect::index(Path::new(self.index.trim())) {
            return Err(language.t("solver-skyshot-index-incomplete").into());
        }
        self.timeout
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| language.t("solver-timeout-too-short").to_owned())
    }

    fn document(&self, source: &str, language: Language) -> Result<String, String> {
        let seconds = self.validate(language)?;
        let mut doc = source
            .parse::<DocumentMut>()
            .map_err(|error| error.to_string())?;
        let table = doc
            .entry("platesolve")
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or_else(|| tr!(language, "solver-invalid-table", table = "platesolve"))?;
        for (key, text) in [
            ("arcsec", &self.arcsec),
            ("arcsec_database", &self.database),
            ("astap", &self.astap),
            ("solve_field", &self.extra[0]),
            ("platesolve3", &self.extra[1]),
            ("platesolve2", &self.extra[2]),
            ("asps", &self.extra[3]),
        ] {
            if text.trim().is_empty() {
                table.remove(key);
            } else {
                table.insert(key, value(text.trim()));
            }
        }
        table.insert("timeout_secs", value(i64::from(seconds)));
        // Both Skyshot overrides are optional; other keys of the section (a mirror) stay.
        let sky = table
            .entry("skyshot")
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or_else(|| {
                tr!(
                    language,
                    "solver-invalid-table",
                    table = "platesolve.skyshot"
                )
            })?;
        for (key, text) in [("executable", &self.skyshot), ("index", &self.index)] {
            if text.trim().is_empty() {
                sky.remove(key);
            } else {
                sky.insert(key, value(text.trim()));
            }
        }
        if sky.is_empty() {
            table.remove("skyshot");
        }
        Ok(doc.to_string())
    }
}

impl Panel {
    pub(super) fn apply(&mut self, update: Update) {
        let result = match update.0 {
            // Requests to the daemon run beside the local paths and never block them.
            Ok(Change::Index(update)) => return self.index.apply(update),
            Ok(Change::Attempt(update)) => return self.attempt.apply(update),
            result => result,
        };
        self.pending = false;
        self.error = None;
        self.message = None;
        match result {
            Ok(Change::Loaded(file, found, saved)) => {
                self.draft = file.draft.clone();
                self.file = Some(*file);
                self.found = Some(found);
                self.saved = saved;
                self.inputs = Inputs::default();
            }
            Ok(Change::Program(path)) => {
                self.draft.arcsec = path.display().to_string();
                self.message = Some("Arcsec 0.7.1");
            }
            Ok(Change::Detected(found)) => self.found = Some(found),
            Ok(Change::Installed(path)) => {
                self.draft.database = path.display().to_string();
                self.message = Some("Arcsec D50");
            }
            Ok(Change::Index(update)) => self.index.apply(update),
            Ok(Change::Attempt(update)) => self.attempt.apply(update),
            Err(error) => self.error = Some(error),
        }
    }

    /// The page was opened: look for the newest image again.
    pub(super) fn opened(&mut self) {
        self.attempt.forget();
    }

    /// Open the line with the Skyshot packages.
    #[cfg(test)]
    pub(super) fn open_skyshot(&mut self) {
        self.open = Some(Row::Skyshot);
    }

    /// Draws the page. `path` is the local daemon's configuration file, `client` the
    /// connection to the daemon (local or remote).
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        path: Option<&Path>,
        client: Option<&Client>,
    ) -> Option<Request> {
        if let Some(task) = self.index.poll(ui.ctx(), client.is_some()) {
            self.waiting.push_back(Task::Index(task));
        }
        let mut task = None;
        if path.is_some() && self.file.is_none() && self.error.is_none() && !self.pending {
            task = Some(Task::Read);
        }
        Card::new()
            .fill_width()
            .title(language.t("solver-heading"))
            .loading(self.pending)
            .show(ui, |ui| {
                let local = path.is_some() && self.file.is_some();
                ui.add_enabled_ui(!self.pending, |ui| {
                    if let Some(next) = self.rows(ui, language, local, client.is_some()) {
                        task = Some(next);
                    }
                });
                if path.is_none() {
                    ui.separator();
                    ui.label(language.t("solver-remote-hint"));
                    ui.hyperlink_to(language.t("solver-setup-link"),"https://github.com/acocalypso/ferrosky/blob/main/docs/PLATE-SOLVERS.md#configure-the-daemon");
                } else if let Some(next) = self.footer(ui, language) {
                    task = Some(next);
                }
            });
        if client.is_some() {
            crate::platform::card_gap(ui);
            let ready = self.index.can_solve();
            if let Some(next) = self.attempt.show(ui, language, ready) {
                self.waiting.push_back(Task::Attempt(next));
            }
        }
        if let Some(task) = task {
            self.pending = true;
            self.error = None;
            self.message = None;
            return Some(Request {
                path: path.map(Path::to_owned),
                client: client.cloned(),
                task,
                language,
            });
        }
        self.waiting.pop_front().map(|task| Request {
            path: path.map(Path::to_owned),
            client: client.cloned(),
            task,
            language,
        })
    }

    /// One line per program, each with its details below when it is open.
    fn rows(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        local: bool,
        connected: bool,
    ) -> Option<Task> {
        let mut task = None;
        let (detail, severity, state, button) = self.index.summary(language, connected);
        if (Line {
            name: SKYSHOT,
            detail: &detail,
            severity,
            state: &state,
            button: connected.then_some(button),
            open: self.open == Some(Row::Skyshot),
        })
        .show(ui, language)
        {
            self.toggle(Row::Skyshot);
        }
        if self.open == Some(Row::Skyshot) {
            if let Some(next) = self.index.details(ui, language) {
                self.waiting.push_back(Task::Index(next));
            }
            if local {
                self.inputs.own_skyshot(ui, language, &mut self.draft);
            }
        }
        for (row, kind, name, detail) in [
            (
                Row::Arcsec,
                PlateSolver::Arcsec,
                ARCSEC,
                "solver-role-arcsec",
            ),
            (Row::Astap, PlateSolver::Astap, ASTAP, "solver-role-astap"),
        ] {
            ui.separator();
            if let Some(next) = self.program(ui, language, local, (row, kind, name, detail)) {
                task = Some(next);
            }
        }
        if local {
            ui.separator();
            ui.collapsing(language.t("solver-more"), |ui| {
                self.inputs.others(ui, language, &mut self.draft);
            });
        }
        task
    }

    /// The line of an external program.
    fn program(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        local: bool,
        (row, kind, name, detail): (Row, PlateSolver, &'static str, &'static str),
    ) -> Option<Task> {
        let entered = |draft: &Draft| {
            let path = if row == Row::Arcsec {
                &draft.arcsec
            } else {
                &draft.astap
            };
            !path.trim().is_empty()
        };
        let set = entered(&self.draft);
        let found = !set && self.found.as_ref().is_some_and(entered);
        let (severity, state, button) = if self.index.configured(kind) {
            (
                Some(Severity::Success),
                "solver-state-ready",
                "solver-details",
            )
        } else if set {
            (
                Some(Severity::Info),
                "solver-state-next-start",
                "solver-details",
            )
        } else if found {
            (Some(Severity::Info), "solver-state-found", "solver-use")
        } else {
            (None, "solver-state-missing", "solver-choose-program")
        };
        let clicked = Line {
            name,
            detail: language.t(detail),
            severity,
            state: language.t(state),
            button: local.then_some(button),
            open: self.open == Some(row),
        }
        .show(ui, language);
        if clicked && found && self.open != Some(row) {
            // One press takes the program that was found; the change is saved below.
            if let Some(found) = &self.found {
                if row == Row::Arcsec {
                    self.draft.arcsec.clone_from(&found.arcsec);
                    if self.draft.database.trim().is_empty() {
                        self.draft.database.clone_from(&found.database);
                    }
                } else {
                    self.draft.astap.clone_from(&found.astap);
                }
            }
        } else if clicked {
            self.toggle(row);
        }
        if !local || self.open != Some(row) {
            return None;
        }
        if row == Row::Arcsec {
            self.inputs.arcsec(ui, language, &mut self.draft)
        } else {
            self.inputs.astap(ui, language, &mut self.draft);
            None
        }
    }

    fn toggle(&mut self, row: Row) {
        self.open = (self.open != Some(row)).then_some(row);
    }

    /// Problems, the saved note and the search. Saves a complete change by itself.
    fn footer(&mut self, ui: &mut egui::Ui, language: Language) -> Option<Task> {
        let mut task = None;
        if let Some(error) = &self.error {
            Banner::new(Severity::Danger, error).show(ui);
            if ui
                .add_enabled(
                    !self.inputs.busy(),
                    Button::secondary(language.t("solver-reload")),
                )
                .clicked()
            {
                task = Some(Task::Read);
            }
            return task;
        }
        let file = self.file.as_ref()?;
        let typing = ui.ctx().egui_wants_keyboard_input() || self.inputs.busy();
        if self.draft != file.draft && !typing && !self.pending {
            if self
                .checked
                .as_ref()
                .is_none_or(|(draft, _)| *draft != self.draft)
            {
                let problem = self.draft.validate(language).err();
                self.checked = Some((self.draft.clone(), problem));
            }
            if let Some((_, Some(problem))) = &self.checked {
                Banner::new(Severity::Warning, problem).show(ui);
                if ui
                    .add(Button::secondary(language.t("solver-discard")))
                    .clicked()
                {
                    self.draft = file.draft.clone();
                    self.inputs = Inputs::default();
                }
            } else {
                return Some(Task::Save(File {
                    original: file.original.clone(),
                    draft: self.draft.clone(),
                }));
            }
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !typing && !self.pending,
                    Button::quiet(language.t("solver-detect-again")),
                )
                .clicked()
            {
                task = Some(Task::Detect(self.draft.clone()));
            }
            if let Some(name) = self.message {
                ui.label(tr!(language, "solver-installed", name = name));
            }
            if self.saved {
                ui.label(language.t("solver-saved-restart"));
            }
        });
        task
    }
}

/// One program: name and role on the left, state and button on the right.
struct Line<'a> {
    name: &'a str,
    detail: &'a str,
    severity: Option<Severity>,
    state: &'a str,
    /// Message id of the button; none when nothing can be changed from here.
    button: Option<&'static str>,
    open: bool,
}

impl Line<'_> {
    /// Below this width the state moves under the name.
    const WIDE: f32 = 520.0;

    fn show(&self, ui: &mut egui::Ui, language: Language) -> bool {
        let t = crate::theme::tokens(ui.ctx());
        let wide = ui.available_width() >= Self::WIDE;
        let state = |ui: &mut egui::Ui| match self.severity {
            Some(severity) => {
                status_text(ui, severity, self.state);
            }
            None => {
                ui.label(RichText::new(self.state).color(t.color.ink_muted));
            }
        };
        let size = egui::vec2(ui.available_width(), t.size.control_height + t.space.stack);
        ui.allocate_ui(size, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let clicked = self.button.is_some_and(|id| {
                    let text = language.t(if self.open { "solver-close" } else { id });
                    ui.add(Button::secondary(text).accessible_name(tr!(
                        language,
                        "solver-button-name",
                        button = text,
                        name = self.name
                    )))
                    .clicked()
                });
                if wide {
                    state(ui);
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.strong(self.name);
                    ui.add(
                        egui::Label::new(RichText::new(self.detail).color(t.color.ink_muted))
                            .wrap(),
                    );
                    if !wide {
                        state(ui);
                    }
                });
                clicked
            })
            .inner
        })
        .inner
    }
}

impl Inputs {
    fn busy(&self) -> bool {
        self.pickers.iter().any(Picker::busy)
    }

    fn arcsec(&mut self, ui: &mut egui::Ui, language: Language, draft: &mut Draft) -> Option<Task> {
        let mut install = None;
        ui.scope(|ui| {
            self.pickers[0].field(
                ui,
                language,
                language.t("solver-arcsec-program"),
                &mut draft.arcsec,
                Kind::Program,
                "arcsec",
            );
            self.pickers[1].field(
                ui,
                language,
                language.t("solver-arcsec-database-folder"),
                &mut draft.database,
                Kind::Folder,
                language.t("solver-automatic-discovery"),
            );
            ui.collapsing(language.t("solver-arcsec-set-up"), |ui| {
                if arcsec::supported()
                    && draft.arcsec.trim().is_empty()
                    && ui
                        .add_enabled(
                            !self.busy(),
                            Button::secondary(language.t("solver-arcsec-download-install")),
                        )
                        .clicked()
                {
                    install = Some(Task::Download);
                }
                ui.hyperlink_to(
                    language.t("solver-arcsec-other-downloads"),
                    "https://github.com/cruzzil/arcsec/releases",
                );
                ui.label(language.t("solver-arcsec-d50-hint"));
                if !draft.arcsec.trim().is_empty() {
                    ui.monospace(format!(
                        "\"{}\" catalog install d50 --yes --dir ...",
                        draft.arcsec.trim()
                    ));
                    if self.confirmed_program != draft.arcsec {
                        self.confirmed_program.clone_from(&draft.arcsec);
                        self.confirm = false;
                    }
                    ui.checkbox(&mut self.confirm, language.t("solver-arcsec-allow-d50"));
                    if ui
                        .add_enabled(
                            self.confirm && !self.busy(),
                            Button::secondary(language.t("solver-arcsec-install-d50")),
                        )
                        .clicked()
                    {
                        install = Some(Task::Install(Install::Arcsec(PathBuf::from(
                            draft.arcsec.trim(),
                        ))));
                        self.confirm = false;
                    }
                }
            });
        });
        install
    }

    /// Optional overrides: an external Skyshot program or an index folder of your own. The
    /// daemon's built-in Skyshot and its installed index need neither.
    fn own_skyshot(&mut self, ui: &mut egui::Ui, language: Language, draft: &mut Draft) {
        let open = !draft.skyshot.trim().is_empty() || !draft.index.trim().is_empty();
        egui::CollapsingHeader::new(language.t("solver-skyshot-external-title"))
            .default_open(open)
            .show(ui, |ui| {
                ui.label(language.t("solver-skyshot-external-hint"));
                self.pickers[2].field(
                    ui,
                    language,
                    language.t("solver-skyshot-program"),
                    &mut draft.skyshot,
                    Kind::Program,
                    "skyshot",
                );
                self.pickers[3].field(
                    ui,
                    language,
                    language.t("solver-skyshot-index-folder"),
                    &mut draft.index,
                    Kind::Folder,
                    "index",
                );
            });
    }

    fn astap(&mut self, ui: &mut egui::Ui, language: Language, draft: &mut Draft) {
        self.pickers[4].field(
            ui,
            language,
            language.t("solver-astap-program"),
            &mut draft.astap,
            Kind::Program,
            "astap_cli",
        );
        ui.hyperlink_to(
            language.t("solver-astap-get"),
            "https://www.hnsky.org/astap.htm",
        );
    }

    /// Further programs and the time limit.
    fn others(&mut self, ui: &mut egui::Ui, language: Language, draft: &mut Draft) {
        for (i, label) in [
            "solve-field",
            "PlateSolve3",
            "PlateSolve2",
            "All Sky Plate Solver",
        ]
        .iter()
        .enumerate()
        {
            if i == 0 || cfg!(windows) {
                self.pickers[6 + i].field(
                    ui,
                    language,
                    label,
                    &mut draft.extra[i],
                    Kind::Program,
                    label,
                );
            }
        }
        Field::new(language.t("solver-timeout"))
            .width(FieldWidth::Narrow)
            .text(ui, &mut draft.timeout);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn solver_edits_preserve_unrelated_settings_and_detect_external_changes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ferroskyd.toml");
        let text = "# My setup\n[api]\nmdns.enabled = false\n[platesolve]\nsimulator = true\n";
        fs::write(&path, text).unwrap();
        let mut file = File::read(&path).unwrap();
        let program = std::env::current_exe().unwrap().display().to_string();
        file.draft.arcsec.clone_from(&program);
        file.draft.extra[0].clone_from(&program);
        file.draft.skyshot = program;
        // The program alone is fine: it then uses the daemon's installed index.
        assert!(file.draft.validate(Language::English).is_ok());
        file.draft.index = root.path().display().to_string();
        assert!(file.draft.validate(Language::English).is_err());
        for name in ["manifest.json", "stars.bin", "keys.bin", "cells.bin"] {
            fs::write(root.path().join(name), b"fixture").unwrap();
        }
        file.draft.timeout = "90".into();
        let expected = file.draft.clone();
        file.save(&path, Language::English).unwrap();
        let loaded = File::read(&path).unwrap();
        assert!(loaded.draft == expected);
        let output = fs::read_to_string(&path).unwrap();
        assert!(output.contains("# My setup"));
        assert!(output.contains("mdns.enabled = false"));
        assert!(
            config::load(Some(&path))
                .unwrap()
                .platesolve
                .unwrap()
                .simulator
        );
        fs::write(&path, text).unwrap();
        assert!(loaded.save(&path, Language::English).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert!(!path.with_extension("toml.part").exists());
    }

    fn page(path: &Path, language: Language, local: bool, found: Draft) -> Harness<'static, Page> {
        let mut panel = Panel::default();
        // The programs of the computer that runs the test play no part.
        let mut file = File::read(path).unwrap();
        file.draft = Draft {
            timeout: "60".into(),
            ..Draft::default()
        };
        panel.apply(Update(Ok(Change::Loaded(Box::new(file), found, false))));
        let path = path.to_owned();
        let mut init = true;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(710.0, 900.0))
            .build_ui_state(
                move |ui, page: &mut Page| {
                    if std::mem::take(&mut init) {
                        crate::theme::Theme::Night.apply(ui.ctx());
                        ui.ctx().request_repaint();
                        return;
                    }
                    let path = local.then_some(path.as_path());
                    if let Some(request) = page.panel.show(ui, language, path, None) {
                        page.request = Some(request);
                    }
                },
                Page {
                    panel,
                    request: None,
                },
            );
        harness.run_steps(3);
        harness
    }

    struct Page {
        panel: Panel,
        request: Option<Request>,
    }

    #[test]
    fn local_paths_open_per_program_and_a_remote_daemon_never_offers_writes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ferroskyd.toml");
        for (language, choose, program) in [
            (
                Language::English,
                "Choose program: Arcsec",
                "Arcsec executable",
            ),
            (
                Language::German,
                "Programm wählen: Arcsec",
                "Arcsec-Programm",
            ),
        ] {
            let mut local = page(&path, language, true, Draft::default());
            assert!(local.query_by_label(program).is_none());
            local.get_by_label(choose).click();
            local.run_steps(3);
            local.get_by_role_and_label(egui::accesskit::Role::TextInput, program);
            assert!(local.state().request.is_none(), "nothing changed yet");
            let remote = page(&path, language, false, Draft::default());
            remote.get_by_label(ARCSEC);
            assert!(remote.query_by_label(choose).is_none());
        }
    }

    #[test]
    fn a_found_program_is_taken_and_saved_with_one_press() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ferroskyd.toml");
        let program = std::env::current_exe().unwrap().display().to_string();
        let found = Draft {
            astap: program.clone(),
            ..Draft::default()
        };
        let mut page = page(&path, Language::English, true, found);
        assert!(page.query_by_label("Use: Arcsec").is_none());
        page.get_by_label("Use: ASTAP").click();
        page.run_steps(3);
        match page.state_mut().request.take().map(|request| request.task) {
            Some(Task::Save(file)) => assert_eq!(file.draft.astap, program),
            _ => panic!("the program was not saved"),
        }
    }

    #[test]
    fn a_wrong_path_is_explained_and_not_saved() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ferroskyd.toml");
        let mut page = page(&path, Language::English, true, Draft::default());
        page.state_mut().panel.draft.astap = "relative".into();
        page.run_steps(3);
        assert!(page.state().request.is_none());
        page.get_by_label("Discard changes").click();
        page.run_steps(3);
        assert_eq!(page.state().panel.draft.astap, "");
    }

    #[test]
    fn invalid_paths_and_zero_timeout_do_not_create_a_configuration() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ferroskyd.toml");
        let mut file = File::read(&path).unwrap();
        file.draft.arcsec = "relative".into();
        assert!(file.draft.validate(Language::German).is_err());
        file.draft.arcsec.clear();
        file.draft.timeout = "0".into();
        assert!(file.save(&path, Language::German).is_err());
        assert!(!path.exists());
    }
}
