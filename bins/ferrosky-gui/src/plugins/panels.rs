// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Draws the panels of a plugin. The plugin only describes them as data
//! ([`ferrosky_plugin_meta::panel`]); reading, calling and drawing happen here, in the style of
//! the program. Nothing a plugin sends is trusted: texts are shown as they are, pictures and
//! lists are limited.

use crate::i18n::tr;
use crate::plot_series::{SeriesStyle, add_series};
use crate::settings_panel::{form::Form, patch::merge};
use crate::theme::components::{
    Button, Card, Dialog, DialogSize, Readout, ReadoutState, Severity, TitleLevel, dialog_actions,
    status_text, title,
};
use crate::theme::{self, Theme};
use crate::ui_preferences::Language;
use eframe::egui;
use egui_plot::{Legend, Plot};
use ferrosky_client::Client;
use ferrosky_plugin_meta::panel::{KnownItem, Method, PanelItem, Placement, PluginPanel, Source};
use reqwest::Method as HttpMethod;
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// Most rows of a table on the screen.
const MAX_ROWS: usize = 200;
/// Longest cell or value in characters.
const MAX_CELL: usize = 200;
/// Largest side of a picture in pixels.
const MAX_SIDE: u32 = 8192;

/// A panel on the screen with its latest readings.
pub(crate) struct View {
    plugin: String,
    name: String,
    panel: PluginPanel,
    /// The panel exists since then; time zero of its charts.
    since: Instant,
    /// Answers of the routes that items read. Items with the same route share one reading.
    routes: BTreeMap<String, Reading>,
    items: Vec<State>,
    confirm: Option<usize>,
}

/// The latest answer of a route.
struct Reading {
    every: Duration,
    value: Option<Result<Value, String>>,
    read_at: Option<Instant>,
    pending: bool,
    /// A call ended while this reading was under way: its answer may be old.
    again: bool,
}

/// What an item keeps between frames.
#[derive(Default)]
struct State {
    /// Latest payload of the item's event.
    event: Option<Value>,
    /// The lines of a chart.
    lines: Vec<VecDeque<[f64; 2]>>,
    form: Option<Form>,
    picture: Option<Result<egui::TextureHandle, String>>,
    picture_at: Option<Instant>,
    /// A call or picture is under way.
    pending: bool,
    /// Answer of the last call.
    answer: Option<Result<(), String>>,
}

/// Work for the plugin.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Request {
    /// Read a route.
    Read { route: String },
    /// Load the picture of an item.
    Picture { item: usize, route: String },
    /// Call a route for an item.
    Call {
        item: usize,
        method: Method,
        route: String,
        body: Value,
    },
}

/// The answer to a [`Request`].
pub(crate) enum Update {
    Read(String, Result<Value, String>),
    Picture(usize, Result<egui::ColorImage, String>),
    Called(usize, Result<(), String>),
}

impl Request {
    /// Run the request for `plugin`.
    pub(crate) async fn execute(self, client: &Client, plugin: &str) -> Update {
        match self {
            Self::Read { route } => {
                let answer = call(client, plugin, HttpMethod::GET, &route, None)
                    .await
                    .and_then(|body| {
                        serde_json::from_slice(&body).map_err(|error| error.to_string())
                    });
                Update::Read(route, answer)
            }
            Self::Picture { item, route } => {
                let picture = match call(client, plugin, HttpMethod::GET, &route, None).await {
                    Ok(body) => tokio::task::spawn_blocking(move || decode(&body))
                        .await
                        .map_err(|error| error.to_string())
                        .and_then(|picture| picture),
                    Err(error) => Err(error),
                };
                Update::Picture(item, picture)
            }
            Self::Call {
                item,
                method,
                route,
                body,
            } => {
                let method = match method {
                    Method::Post => HttpMethod::POST,
                    Method::Put => HttpMethod::PUT,
                    Method::Delete => HttpMethod::DELETE,
                };
                let answer = call(client, plugin, method, &route, Some(body)).await;
                Update::Called(item, answer.map(|_| ()))
            }
        }
    }
}

/// Call a route of the plugin; a refusal is an error with its text.
async fn call(
    client: &Client,
    plugin: &str,
    method: HttpMethod,
    route: &str,
    body: Option<Value>,
) -> Result<Vec<u8>, String> {
    let body = body
        .filter(|body| !body.is_null())
        .map(|body| ("application/json", body.to_string().into()));
    let answer = client
        .plugin_api(method, plugin, route, body)
        .await
        .map_err(|error| crate::i18n::client_error_text(&error))?;
    if (200..300).contains(&answer.status) {
        return Ok(answer.body.to_vec());
    }
    Err(refusal_text(
        &answer.body,
        answer.status,
        crate::i18n::error_language(),
    ))
}

/// What a refused call says: the translated reason of a problem that has one, else its own
/// words.
fn refusal_text(body: &[u8], status: u16, language: Language) -> String {
    let parsed = serde_json::from_slice::<ferrosky_proto::Problem>(body);
    if let Some(problem) = parsed.ok().filter(|problem| problem.reason.is_some()) {
        return short(&crate::i18n::problem_text_in(&problem, language));
    }
    // A problem of the daemon or of the plugin says what went wrong.
    let problem: Value = serde_json::from_slice(body).unwrap_or_default();
    let text = problem["detail"].as_str().or(problem["title"].as_str());
    text.map_or_else(|| format!("HTTP {status}"), short)
}

fn decode(bytes: &[u8]) -> Result<egui::ColorImage, String> {
    let mut reader = ::image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    let mut limits = ::image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    let pixels = reader
        .decode()
        .map_err(|error| error.to_string())?
        .into_rgba8();
    let size = [pixels.width() as usize, pixels.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, &pixels))
}

impl View {
    /// Show `panel` of the plugin with this id and name.
    pub(crate) fn new(plugin: &str, name: &str, panel: PluginPanel) -> Self {
        let mut routes = BTreeMap::new();
        let mut items = Vec::with_capacity(panel.items.len());
        for item in &panel.items {
            for source in sources(item) {
                if let Source::Route { route, every_s, .. } = source {
                    let every = Duration::from_secs((*every_s).into());
                    routes
                        .entry(route.clone())
                        .and_modify(|reading: &mut Reading| {
                            reading.every = reading.every.min(every);
                        })
                        .or_insert(Reading {
                            every,
                            value: None,
                            read_at: None,
                            pending: false,
                            again: false,
                        });
                }
            }
            let mut state = State::default();
            match item {
                PanelItem::Known(KnownItem::Chart { series, .. }) => {
                    state.lines = vec![VecDeque::new(); series.len()];
                }
                PanelItem::Known(KnownItem::Form { schema, .. }) => {
                    let defaults = ferrosky_plugin_meta::schema::with_defaults(
                        schema,
                        &Value::Object(serde_json::Map::new()),
                    );
                    state.form = Some(Form::for_params(&with_given(schema), &defaults).plain());
                }
                _ => {}
            }
            items.push(state);
        }
        Self {
            plugin: plugin.to_owned(),
            name: name.to_owned(),
            panel,
            since: Instant::now(),
            routes,
            items,
            confirm: None,
        }
    }

    /// Id of the plugin.
    pub(crate) fn plugin(&self) -> &str {
        &self.plugin
    }

    /// Name of the plugin.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Title of the panel.
    pub(crate) fn title(&self) -> &str {
        &self.panel.title
    }

    /// Where the panel appears.
    pub(crate) fn placement(&self) -> Placement {
        self.panel.placement
    }

    /// Whether this is `panel` of that plugin, unchanged.
    pub(crate) fn shows(&self, plugin: &str, name: &str, panel: &PluginPanel) -> bool {
        self.plugin == plugin && self.name == name && self.panel == *panel
    }

    /// Readings that are due while the panel is on the screen.
    pub(crate) fn due(&mut self, ctx: &egui::Context) -> Vec<Request> {
        let mut requests = Vec::new();
        let mut next = Duration::MAX;
        let mut check = |at: Option<Instant>, every: Duration, pending: &mut bool| {
            let wait = at.map_or(Duration::ZERO, |at| every.saturating_sub(at.elapsed()));
            if *pending {
                return false;
            }
            if wait.is_zero() {
                *pending = true;
                return true;
            }
            next = next.min(wait);
            false
        };
        for (route, reading) in &mut self.routes {
            if check(reading.read_at, reading.every, &mut reading.pending) {
                requests.push(Request::Read {
                    route: route.clone(),
                });
            }
        }
        for (index, (item, state)) in self.panel.items.iter().zip(&mut self.items).enumerate() {
            let PanelItem::Known(KnownItem::Image { route, every_s, .. }) = item else {
                continue;
            };
            let every = every_s.map_or(Duration::MAX, |every| Duration::from_secs(every.into()));
            if check(state.picture_at, every, &mut state.pending) {
                requests.push(Request::Picture {
                    item: index,
                    route: route.clone(),
                });
            }
        }
        if next < Duration::MAX {
            ctx.request_repaint_after(next);
        }
        requests
    }

    /// Take an answer.
    pub(crate) fn apply(&mut self, ctx: &egui::Context, update: Update) {
        match update {
            Update::Read(route, answer) => {
                let Some(reading) = self.routes.get_mut(&route) else {
                    return;
                };
                reading.pending = false;
                reading.read_at = (!std::mem::take(&mut reading.again)).then(Instant::now);
                reading.value = Some(answer);
                if let Some(Ok(value)) = &reading.value {
                    let value = value.clone();
                    self.chart(
                        |source| matches!(source, Source::Route { route: r, .. } if *r == route),
                        &value,
                    );
                }
            }
            Update::Picture(item, picture) => {
                let Some(state) = self.items.get_mut(item) else {
                    return;
                };
                state.pending = false;
                state.picture_at = Some(Instant::now());
                state.picture = Some(picture.map(|pixels| {
                    let name = format!("plugin-{}-{}-{item}", self.plugin, self.panel.id);
                    ctx.load_texture(name, pixels, egui::TextureOptions::LINEAR)
                }));
            }
            Update::Called(item, answer) => {
                let Some(state) = self.items.get_mut(item) else {
                    return;
                };
                state.pending = false;
                state.answer = Some(answer);
                // What the call changed should be on the screen at once.
                for reading in self.routes.values_mut() {
                    reading.read_at = None;
                    reading.again = reading.pending;
                }
            }
        }
    }

    /// Take the event `name` (without the prefix of the plugin).
    pub(crate) fn event(&mut self, name: &str, data: &Value) {
        let wanted =
            |source: &Source| matches!(source, Source::Event { event, .. } if event == name);
        for (item, state) in self.panel.items.iter().zip(&mut self.items) {
            if sources(item).into_iter().any(wanted) {
                state.event = Some(data.clone());
            }
        }
        self.chart(wanted, data);
    }

    /// Add a new value to the lines of every chart that reads it.
    fn chart(&mut self, wanted: impl Fn(&Source) -> bool, value: &Value) {
        let now = self.since.elapsed().as_secs_f64();
        for (item, state) in self.panel.items.iter().zip(&mut self.items) {
            let PanelItem::Known(KnownItem::Chart { series, points, .. }) = item else {
                continue;
            };
            let limit = *points as usize;
            for (line, kept) in series.iter().zip(&mut state.lines) {
                if !wanted(&line.source) {
                    continue;
                }
                match value.pointer(line.source.pointer()) {
                    Some(Value::Array(list)) => {
                        *kept = list
                            .iter()
                            .enumerate()
                            .filter_map(|(index, entry)| point(index, entry))
                            .take(limit)
                            .collect();
                    }
                    Some(number) => {
                        if let Some(y) = number.as_f64() {
                            kept.push_back([now, y]);
                            while kept.len() > limit {
                                kept.pop_front();
                            }
                        }
                    }
                    None => {}
                }
            }
        }
    }

    /// The value of a source: the answer, an error, or nothing yet.
    fn value<'a>(&'a self, item: usize, source: &Source) -> Option<Result<&'a Value, &'a str>> {
        let whole = match source {
            Source::Route { route, .. } => match self.routes.get(route)?.value.as_ref()? {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            },
            Source::Event { .. } => self.items.get(item)?.event.as_ref()?,
        };
        whole.pointer(source.pointer()).map(Ok)
    }

    /// Draw the panel. `ready` means the daemon can be reached.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        language: Language,
        ready: bool,
    ) -> Vec<Request> {
        let mut requests = Vec::new();
        let heading = self.panel.title.clone();
        let id = egui::Id::unique(("plugin-panel", &self.plugin, &self.panel.id));
        ui.push_id(id, |ui| {
            Card::new().fill_width().title(&heading).show(ui, |ui| {
                ui.weak(tr!(
                    language,
                    "plugins-panel-of",
                    plugin = self.name.as_str()
                ));
                for index in 0..self.panel.items.len() {
                    ui.push_id(index, |ui| {
                        requests.extend(self.item(ui, index, theme, language, ready));
                    });
                }
            });
        });
        requests.extend(self.question(ui.ctx(), language));
        requests
    }

    fn item(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        theme: Theme,
        language: Language,
        ready: bool,
    ) -> Option<Request> {
        let item = match &self.panel.items[index] {
            PanelItem::Known(item) => item.clone(),
            PanelItem::Unknown(kind) => {
                self.unknown(ui, language, kind);
                return None;
            }
        };
        match item {
            KnownItem::Text { text } => {
                ui.label(text);
            }
            KnownItem::Value {
                label,
                source,
                unit,
                decimals,
            } => self.reading(
                ui,
                index,
                language,
                &label,
                &source,
                unit.as_deref(),
                decimals,
            ),
            KnownItem::Chart {
                title: heading,
                series,
                unit,
                ..
            } => {
                title(ui, TitleLevel::Section, &heading);
                let names: Vec<_> = series.into_iter().map(|line| line.label).collect();
                self.plot(ui, index, theme, language, &names, unit.as_deref());
            }
            KnownItem::Image { label, .. } => self.picture(ui, index, language, &label),
            KnownItem::Table {
                title: heading,
                source,
                columns,
            } => {
                if let Some(heading) = heading {
                    title(ui, TitleLevel::Section, &heading);
                }
                self.table(ui, index, language, &source, &columns);
            }
            KnownItem::Button {
                label,
                route,
                method,
                body,
                confirm,
            } => {
                let state = &mut self.items[index];
                let clicked = ui
                    .add_enabled(ready && !state.pending, Button::secondary(label))
                    .clicked();
                answer(ui, state, language);
                if clicked && confirm.is_some() {
                    self.confirm = Some(index);
                } else if clicked {
                    state.pending = true;
                    state.answer = None;
                    return Some(Request::Call {
                        item: index,
                        method,
                        route,
                        body,
                    });
                }
            }
            KnownItem::Form {
                title: heading,
                schema,
                route,
                method,
                submit,
            } => {
                if let Some(heading) = heading {
                    title(ui, TitleLevel::Section, &heading);
                }
                return self
                    .form(ui, index, theme, language, ready, &schema, &submit)
                    .map(|body| Request::Call {
                        item: index,
                        method,
                        route,
                        body,
                    });
            }
        }
        None
    }

    /// An item of a newer Ferrosky.
    fn unknown(&self, ui: &mut egui::Ui, language: Language, kind: &str) {
        let text = tr!(
            language,
            "plugins-unknown-item",
            plugin = self.name.as_str(),
            kind = short(kind)
        );
        status_text(ui, Severity::Info, text);
    }

    #[allow(clippy::too_many_arguments, reason = "the fields of one item")]
    fn reading(
        &self,
        ui: &mut egui::Ui,
        index: usize,
        language: Language,
        label: &str,
        source: &Source,
        unit: Option<&str>,
        decimals: Option<u8>,
    ) {
        let value = self.value(index, source);
        let text = match value {
            Some(Ok(value)) => text_of(value, decimals, language),
            _ => "-".to_owned(),
        };
        let mut readout = Readout::new(label, &text);
        if let Some(unit) = unit {
            readout = readout.unit(unit);
        }
        if let Some(Err(error)) = value {
            readout = readout.state(ReadoutState::Stale).note(error);
        }
        ui.add(readout);
    }

    fn plot(
        &self,
        ui: &mut egui::Ui,
        index: usize,
        theme: Theme,
        language: Language,
        names: &[String],
        unit: Option<&str>,
    ) {
        let lines = &self.items[index].lines;
        if lines.iter().all(VecDeque::is_empty) {
            ui.weak(language.t("plugins-no-values"));
            return;
        }
        let height = theme::tokens(ui.ctx()).size.plot_height / 2.0;
        let mut plot = Plot::new(ui.scope_id().with("chart"))
            .height(height)
            .allow_scroll(false)
            .allow_zoom(false)
            .allow_drag(false)
            .allow_boxed_zoom(false);
        if let Some(unit) = unit {
            plot = plot.y_axis_label(unit);
        }
        if names.len() > 1 {
            plot = plot.legend(Legend::default());
        }
        plot.show(ui, |plot| {
            for (index, (name, line)) in names.iter().zip(lines).enumerate() {
                let points = line.iter().copied().collect();
                add_series(plot, name, points, SeriesStyle::new(theme, index));
            }
        });
    }

    fn picture(&self, ui: &mut egui::Ui, index: usize, language: Language, label: &str) {
        match &self.items[index].picture {
            Some(Ok(texture)) => {
                let t = theme::tokens(ui.ctx());
                let room = egui::vec2(ui.available_width(), t.size.plot_height);
                ui.add(
                    egui::Image::from_texture(texture)
                        .fit_to_exact_size(room)
                        .maintain_aspect_ratio(true)
                        .tint(t.color.texture_tint())
                        .alt_text(label),
                );
                ui.weak(label);
            }
            Some(Err(error)) => {
                status_text(ui, Severity::Warning, format!("{label}: {error}"));
            }
            None => {
                ui.weak(tr!(language, "plugins-picture-loading", picture = label));
            }
        }
    }

    fn table(
        &self,
        ui: &mut egui::Ui,
        index: usize,
        language: Language,
        source: &Source,
        columns: &[ferrosky_plugin_meta::panel::Column],
    ) {
        let rows = match self.value(index, source) {
            Some(Ok(Value::Array(rows))) if !rows.is_empty() => rows,
            Some(Err(error)) => {
                status_text(ui, Severity::Warning, error);
                return;
            }
            _ => {
                ui.weak(language.t("plugins-no-values"));
                return;
            }
        };
        egui::ScrollArea::horizontal().show(ui, |ui| {
            egui::Grid::new("table").striped(true).show(ui, |ui| {
                for column in columns {
                    ui.strong(&column.title);
                }
                ui.end_row();
                for row in rows.iter().take(MAX_ROWS) {
                    for column in columns {
                        let cell = row.pointer(&column.pointer).unwrap_or(&Value::Null);
                        ui.label(text_of(cell, None, language));
                    }
                    ui.end_row();
                }
            });
        });
        if rows.len() > MAX_ROWS {
            ui.weak(tr!(
                language,
                "plugins-more-rows",
                shown = MAX_ROWS,
                all = rows.len()
            ));
        }
    }

    #[allow(clippy::too_many_arguments, reason = "the fields of one item")]
    fn form(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        theme: Theme,
        language: Language,
        ready: bool,
        schema: &Value,
        submit: &str,
    ) -> Option<Value> {
        let state = &mut self.items[index];
        let form = state.form.as_mut()?;
        form.show(ui, theme.palette(), &[], language);
        let clicked = ui
            .add_enabled(ready && !state.pending, Button::primary(submit))
            .clicked();
        let mut body = None;
        if clicked {
            state.answer = None;
            // The plugin gets every field, not only the ones that were touched.
            match form.changes(language) {
                Ok(changes) => {
                    let empty = Value::Object(serde_json::Map::new());
                    let mut value = ferrosky_plugin_meta::schema::with_defaults(schema, &empty);
                    merge(&mut value, &changes);
                    state.pending = true;
                    body = Some(value);
                }
                Err(error) => state.answer = Some(Err(error)),
            }
        }
        answer(ui, state, language);
        body
    }

    /// The question in front of a call.
    fn question(&mut self, ctx: &egui::Context, language: Language) -> Option<Request> {
        let index = self.confirm?;
        let PanelItem::Known(KnownItem::Button {
            label,
            route,
            method,
            body,
            confirm: Some(question),
        }) = self.panel.items.get(index)?
        else {
            self.confirm = None;
            return None;
        };
        let id = ("plugin-question", &self.plugin, &self.panel.id);
        let response = Dialog::new(id, DialogSize::Small, label).show(ctx, |ui, first| {
            ui.label(question);
            ui.weak(tr!(
                language,
                "plugins-panel-of",
                plugin = self.name.as_str()
            ));
            let actions = dialog_actions(
                ui,
                Button::danger(label),
                Button::secondary(language.t("plugins-cancel")),
                first,
            );
            (actions.commit.clicked(), actions.safe.clicked())
        });
        let (sure, cancel) = response.inner;
        let request = sure.then(|| Request::Call {
            item: index,
            method: *method,
            route: route.clone(),
            body: body.clone(),
        });
        if sure || cancel || response.close_requested {
            self.confirm = None;
        }
        if request.is_some() {
            let state = &mut self.items[index];
            state.pending = true;
            state.answer = None;
        }
        request
    }
}

/// How the last call of an item ended.
fn answer(ui: &mut egui::Ui, state: &State, language: Language) {
    if state.pending {
        ui.weak(language.t("plugins-working"));
        return;
    }
    match &state.answer {
        Some(Ok(())) => {
            status_text(ui, Severity::Success, language.t("plugins-done"));
        }
        Some(Err(error)) => {
            status_text(ui, Severity::Danger, error);
        }
        None => {}
    }
}

/// The schema with every field that has a default as a required one, so that its switch "Set a
/// value" does not show: there always is a value.
fn with_given(schema: &Value) -> Value {
    let mut schema = schema.clone();
    let given: Vec<Value> = schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, field)| !field["default"].is_null())
        .map(|(key, _)| key.as_str().into())
        .collect();
    if !schema["required"].is_array() {
        schema["required"] = Value::Array(Vec::new());
    }
    if let Some(required) = schema["required"].as_array_mut() {
        required.extend(given);
    }
    schema
}

/// The sources an item reads.
fn sources(item: &PanelItem) -> Vec<&Source> {
    match item {
        PanelItem::Known(KnownItem::Value { source, .. } | KnownItem::Table { source, .. }) => {
            vec![source]
        }
        PanelItem::Known(KnownItem::Chart { series, .. }) => {
            series.iter().map(|line| &line.source).collect()
        }
        _ => Vec::new(),
    }
}

/// A point of a list: a number at its index, or an `[x, y]` pair.
#[allow(clippy::cast_precision_loss, reason = "an index of at most 2000")]
fn point(index: usize, entry: &Value) -> Option<[f64; 2]> {
    match entry {
        Value::Array(pair) => Some([pair.first()?.as_f64()?, pair.get(1)?.as_f64()?]),
        entry => Some([index as f64, entry.as_f64()?]),
    }
}

/// A JSON value as people read it.
fn text_of(value: &Value, decimals: Option<u8>, language: Language) -> String {
    match value {
        Value::Null => "-".to_owned(),
        Value::Bool(true) => language.t("plugins-yes").to_owned(),
        Value::Bool(false) => language.t("plugins-no").to_owned(),
        Value::String(text) => short(text),
        Value::Number(number) => match (number.as_f64(), decimals) {
            (Some(number), Some(decimals)) => language.decimal(number, decimals.into()),
            _ if number.is_f64() => match language {
                Language::English => number.to_string(),
                Language::German => number.to_string().replace('.', ","),
            },
            _ => number.to_string(),
        },
        other => short(&other.to_string()),
    }
}

fn short(text: &str) -> String {
    match text.char_indices().nth(MAX_CELL) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx;
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;

    fn view(items: &Value) -> View {
        let panel = json!({
            "id": "main", "title": "Framing", "placement": "toolsPage", "items": items
        });
        let mut panels = ferrosky_plugin_meta::panel::parse_panels("panels", &[panel]).unwrap();
        View::new("framering", "Frame Ring", panels.remove(0))
    }

    /// One item of every type.
    fn every_item() -> View {
        view(&json!([
            {"type": "text", "text": "Turn the ring until the angle fits."},
            {"type": "value", "label": "Angle", "unit": "deg", "decimals": 1,
             "source": {"route": "/state", "pointer": "/angle"}},
            {"type": "value", "label": "Locked", "source": {"event": "ring", "pointer": "/locked"}},
            {"type": "chart", "title": "Error", "points": 3, "series": [
                {"label": "Error", "source": {"route": "/state", "pointer": "/error"}},
                {"label": "Trend", "source": {"event": "ring", "pointer": "/trend"}}]},
            {"type": "table", "source": {"route": "/state", "pointer": "/stars"},
             "columns": [{"title": "Star", "pointer": "/name"}, {"title": "Flux", "pointer": "/flux"}]},
            {"type": "image", "label": "Field", "route": "/field.png"},
            {"type": "button", "label": "Reset", "route": "/reset", "confirm": "Forget the angle?"},
            {"type": "button", "label": "Measure", "route": "/measure"},
            {"type": "form", "route": "/target", "submit": "Apply", "schema": {
                "type": "object", "required": ["angle"], "properties": {
                    "angle": {"type": "number", "title": "Target angle", "default": 12.5},
                    "limit": {"type": "integer", "title": "Limit", "description": "Empty: none"},
                    "fast": {"type": "boolean", "title": "Fast", "default": true}}}},
            {"type": "hologram", "beam": 1}
        ]))
    }

    fn fill(view: &mut View, ctx: &egui::Context) {
        let state = json!({"angle": 41.26, "error": 2, "stars": [{"name": "Vega", "flux": 8.5}]});
        view.apply(ctx, Update::Read("/state".into(), Ok(state)));
        view.event(
            "ring",
            &json!({"locked": true, "trend": [[0, 1], [1, 3], [2, 2]]}),
        );
        let pixels = egui::ColorImage::filled([4, 4], egui::Color32::GRAY);
        view.apply(ctx, Update::Picture(5, Ok(pixels)));
    }

    /// The panel in a window, and the requests of the last frames.
    fn harness(theme: Theme, view: View) -> Harness<'static, (View, Vec<Request>)> {
        let mut themed = false;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(620.0, 1500.0))
            .build_ctx_state(
                move |ctx, (view, requests): &mut (View, Vec<Request>)| {
                    if !std::mem::replace(&mut themed, true) {
                        theme.apply(ctx);
                        ctx.request_repaint();
                        return;
                    }
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        requests.extend(view.show(ui, theme, Language::English, true));
                    });
                },
                (view, Vec::new()),
            );
        harness.run_steps(4);
        harness
    }

    fn click(h: &mut Harness<'_, (View, Vec<Request>)>, label: &str) {
        h.get_by_role_and_label(egui::accesskit::Role::Button, label)
            .click();
        h.run_steps(4);
    }

    #[test]
    fn a_refusal_with_a_reason_is_translated() {
        let body = json!({
            "type": "about:blank", "title": "Conflict", "status": 409, "code": "invalid-state",
            "detail": "a sequence is running", "reason": "time-sync-busy"
        });
        let said = refusal_text(body.to_string().as_bytes(), 409, Language::German);
        assert!(said.starts_with("Eine "), "{said}");
        let plain = refusal_text(br#"{"detail":"ring stuck"}"#, 500, Language::German);
        assert_eq!(plain, "ring stuck");
    }

    #[test]
    fn every_item_is_drawn_in_every_theme() {
        for theme in [Theme::Day, Theme::Dark, Theme::Night] {
            let mut h = harness(theme, every_item());
            assert!(h.query_by_label_contains("Loading Field").is_some());
            let ctx = h.ctx.clone();
            fill(&mut h.state_mut().0, &ctx);
            h.run_steps(4);
            for text in [
                "Framing",
                "Frame Ring",
                "Turn the ring",
                "41.3",
                "Vega",
                "8.5",
                "Field",
                "Target angle",
                "Empty: none",
                "hologram",
            ] {
                assert!(
                    h.query_all_by_label_contains(text).next().is_some(),
                    "{text}"
                );
            }
            assert!(h.query_by_label_contains("Set a value").is_none());
            assert!(h.query_by_label_contains("Loading Field").is_none());
            // For looking at it: a folder for the pictures.
            if let Ok(folder) = std::env::var("FERROSKY_PANEL_PICTURES") {
                let picture = h.render().expect("a graphics adapter");
                picture.save(format!("{folder}/{theme:?}.png")).unwrap();
            }
        }
    }

    #[test]
    fn items_share_a_reading_and_a_call_reads_again() {
        let ctx = egui::Context::default();
        let mut view = every_item();
        let first = view.due(&ctx);
        assert_eq!(
            first,
            [
                Request::Read {
                    route: "/state".into()
                },
                Request::Picture {
                    item: 5,
                    route: "/field.png".into()
                },
            ]
        );
        assert!(view.due(&ctx).is_empty(), "both are under way");
        fill(&mut view, &ctx);
        assert!(view.due(&ctx).is_empty(), "not due yet");
        view.apply(&ctx, Update::Called(7, Ok(())));
        let read = [Request::Read {
            route: "/state".into(),
        }];
        assert_eq!(view.due(&ctx), read);
        // An answer that was on its way during a call can be old.
        view.apply(&ctx, Update::Called(7, Ok(())));
        fill(&mut view, &ctx);
        assert_eq!(view.due(&ctx), read);
        fill(&mut view, &ctx);
        assert_eq!(view.due(&ctx).len(), 0);
    }

    #[test]
    fn a_chart_adds_numbers_and_replaces_lists() {
        let ctx = egui::Context::default();
        let mut view = every_item();
        for error in 0..5 {
            view.apply(
                &ctx,
                Update::Read("/state".into(), Ok(json!({"error": error}))),
            );
        }
        let kept: Vec<_> = view.items[3].lines[0]
            .iter()
            .map(|point| point[1])
            .collect();
        assert_eq!(kept, [2.0, 3.0, 4.0]);
        view.event("ring", &json!({"trend": [7, 8]}));
        view.event("ring", &json!({"trend": [9, 10]}));
        view.event("other", &json!({"trend": [1]}));
        assert_eq!(view.items[3].lines[1], [[0.0, 9.0], [1.0, 10.0]]);
    }

    #[test]
    fn a_question_comes_before_the_call() {
        let mut h = harness(Theme::Dark, every_item());
        click(&mut h, "Reset");
        assert!(h.query_by_label_contains("Forget the angle?").is_some());
        assert_eq!(h.state().1.len(), 0);
        click(&mut h, "Cancel");
        assert_eq!(h.state().1.len(), 0);
        click(&mut h, "Measure");
        let call = |item, route: &str| Request::Call {
            item,
            method: Method::Post,
            route: route.into(),
            body: Value::Null,
        };
        assert_eq!(h.state().1, [call(7, "/measure")]);
        // The answer of the plugin stands beside the button.
        let ctx = h.ctx.clone();
        let refused = Err("The ring is stuck.".to_owned());
        h.state_mut().0.apply(&ctx, Update::Called(7, refused));
        h.run_steps(4);
        assert!(h.query_by_label_contains("The ring is stuck.").is_some());
    }

    #[test]
    fn a_form_sends_every_field() {
        let mut h = harness(Theme::Dark, every_item());
        click(&mut h, "Apply");
        let [
            Request::Call {
                item: 8,
                route,
                body,
                ..
            },
        ] = &h.state().1[..]
        else {
            panic!("{:?}", h.state().1);
        };
        assert_eq!(route, "/target");
        assert_eq!(body, &json!({"angle": 12.5, "fast": true}));
    }

    #[test]
    fn an_optional_field_is_sent_when_it_has_text() {
        let mut h = harness(Theme::Dark, every_item());
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Limit")
            .click();
        h.run_steps(2);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Limit")
            .type_text("7");
        h.run_steps(2);
        click(&mut h, "Apply");
        let Some(Request::Call { body, .. }) = h.state().1.last() else {
            panic!("{:?}", h.state().1);
        };
        assert_eq!(body, &json!({"angle": 12.5, "fast": true, "limit": 7}));
    }
}
