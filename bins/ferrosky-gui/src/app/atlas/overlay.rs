// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The panels that float over the map: search, tools and the bar of the target. None of them
//! ever changes the size of the map.
use super::{
    App, Area, Button, Coordinates, Drawer, Duration, EpochDto, Instant, Key, Language, Panel,
    Point, Reply, Selection, Severity, Target, TargetAction, Update, Uuid, data, egui, status_text,
    theme,
};
use crate::app::SettingsTab;
use crate::i18n::tr;
use crate::targets::kind_name;
use crate::theme::components::{Card, Check, Field, FieldWidth, input};
use crate::ui_preferences::Change;
use eframe::egui::{Align, Align2, Layout, Pos2, Rect, RichText};
use ferrosky_proto::catalog::CatalogQuery;

/// Pause after the last key before the search starts.
const TYPING: Duration = Duration::from_millis(300);
/// Below this map width an open tool takes the place of the matches.
const ROOMY: f32 = 760.0;

/// A panel at a corner of the map, `width` wide with its padding. It lies in its own layer, so
/// the map below it neither moves nor zooms. Returns the result and where the panel lies.
fn float<R>(
    ctx: &egui::Context,
    id: &'static str,
    (corner, at): (Align2, Pos2),
    width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, Rect) {
    let t = theme::tokens(ctx);
    let width = width - 2.0 * (t.size.card_padding + t.shape.line);
    let shown = egui::Area::new(egui::Id::unique(("atlas", id)))
        .order(egui::Order::Middle)
        .pivot(corner)
        .fixed_pos(at)
        .movable(false)
        .fade_in(false)
        .show(ctx, |ui| {
            Card::new().show(ui, |ui| {
                ui.set_width(width);
                add(ui)
            })
        });
    (shown.inner.inner, shown.response.rect)
}

/// The name of the map's middle when no target is selected.
fn map_middle(lang: Language, ra_deg: f64, dec_deg: f64) -> String {
    let ra = lang.decimal(ra_deg, 4);
    format!("Atlas {ra} {}", lang.signed(dec_deg, 4))
}

impl App {
    /// Start the search of the text when its author pauses or presses Enter.
    pub(super) fn atlas_find(&mut self, ctx: &egui::Context) {
        let panel = &mut self.atlas;
        let Some(typed) = panel.typed else {
            return;
        };
        let wait = TYPING.saturating_sub(typed.elapsed());
        if !wait.is_zero() && !panel.pick {
            ctx.request_repaint_after(wait);
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        panel.typed = None;
        let query = CatalogQuery {
            q: Some(panel.text.trim().to_owned()),
            limit: Some(6),
            ..CatalogQuery::default()
        };
        let id = Uuid::now_v7();
        panel.search = Some(id);
        self.dispatch(ctx, async move {
            let result = client
                .catalog_search(&query)
                .await
                .map_err(|e| crate::i18n::client_error_text(&e));
            Update::Atlas(Box::new(Reply::Search(id, result)))
        });
    }

    pub(super) fn atlas_overlay(&mut self, ctx: &egui::Context, map: Rect, lang: Language) {
        let t = theme::tokens(ctx);
        let gap = t.space.stack;
        let inner = map.shrink(gap);
        let roomy = map.width() >= ROOMY;
        let open = self.atlas.drawer != Drawer::Closed;

        let padding = 2.0 * (t.size.card_padding + t.shape.line);
        let tools = float(
            ctx,
            "tools",
            (Align2::RIGHT_TOP, inner.right_top()),
            t.size.field_width[0] * 1.25 + padding,
            |ui| self.atlas.tools(ui, lang),
        )
        .1;
        let bar = float(
            ctx,
            "target",
            (Align2::LEFT_BOTTOM, inner.left_bottom()),
            inner.width(),
            |ui| self.atlas_bar(ctx, ui, lang),
        )
        .1;

        // On a small map the tool lies below the search, so the middle of the map stays visible.
        let width = (t.size.device_list_width + padding).min(inner.width() * 0.45);
        let mut pick = None;
        let search = float(
            ctx,
            "search",
            (Align2::LEFT_TOP, inner.left_top()),
            width,
            |ui| {
                pick = self.atlas.search_panel(ui, lang, roomy || !open);
            },
        )
        .1;
        if let Some(target) = pick {
            self.atlas_select(ctx, target);
        }
        let left = if roomy {
            inner.left()
        } else {
            search.right() + gap
        };
        let free = Rect::from_min_max(
            Pos2::new(left, inner.top()),
            Pos2::new(tools.left() - gap, bar.top() - gap),
        );
        self.atlas_credit(ctx, free, roomy);

        if open {
            let (corner, at, width) = if roomy {
                let at = Pos2::new(tools.left() - gap, inner.top());
                (Align2::RIGHT_TOP, at, t.size.side_panel_width)
            } else {
                let at = Pos2::new(inner.left(), search.bottom() + gap);
                (Align2::LEFT_TOP, at, width)
            };
            let height = bar.top() - gap - at.y - padding;
            float(ctx, "drawer", (corner, at), width, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("atlas-drawer")
                    .auto_shrink([false, true])
                    .max_height(height)
                    .min_scrolled_height(height)
                    .show(ui, |ui| self.atlas_drawer(ctx, ui, lang));
            });
        }
    }

    /// The credit of the pictures: at the bottom of the free part of the map, or on a small map at
    /// its top, where the panels leave the most room.
    fn atlas_credit(&self, ctx: &egui::Context, free: Rect, roomy: bool) {
        if !self.atlas.tiles.enabled || self.atlas.observer != super::Observer::Settled {
            return;
        }
        let t = theme::tokens(ctx);
        let painter = ctx.layer_painter(egui::LayerId::background());
        let source = self.atlas.tiles.source();
        let text = painter.layout(
            format!("{}: {}", source.name, source.attribution),
            egui::FontId::proportional(t.text.caption),
            t.color.ink_muted,
            free.width().max(0.0),
        );
        let place = if roomy {
            Align2::LEFT_BOTTOM.anchor_size(free.left_bottom(), text.size())
        } else {
            Align2::CENTER_TOP.anchor_size(free.center_top(), text.size())
        };
        painter.rect_filled(place.expand(3.0), 2.0, t.color.viewport.gamma_multiply(0.7));
        painter.galley(place.min, text, t.color.ink_muted);
    }

    fn atlas_drawer(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, lang: Language) {
        match self.atlas.drawer {
            Drawer::Closed => {}
            Drawer::Layers => {
                let before = self.atlas.tiles.chosen().id.clone();
                let downloads = self.atlas.layers(ui, lang);
                let survey = self.atlas.tiles.chosen().id.clone();
                if survey != before {
                    self.apply_interface(ctx, Change::AtlasSurvey(survey));
                }
                self.atlas_landscapes(ctx, ui, lang);
                if downloads {
                    self.settings_tab = SettingsTab::Surveys;
                    self.shell.nav.area = Area::Settings;
                    self.atlas.tiles.refresh();
                }
            }
            Drawer::Framing => self.atlas_framing(ctx, ui, lang),
            Drawer::Clock => self.atlas.clock_controls(ui, lang),
            Drawer::Telescope => self.atlas.telescope(ui, lang),
        }
    }

    /// The target, or the middle of the map, with everything that can be done with it.
    fn atlas_bar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, lang: Language) {
        let p = self.atlas.view.center;
        let target = self
            .selected
            .as_ref()
            .filter(|t| t.coordinates.as_ref().is_some_and(|c| data::point(c) == p));
        let (name, title) = self.atlas_name(p, target, lang);
        let detail = self.atlas_detail(p, target.is_some(), lang);
        let selection = Selection {
            name: name.clone(),
            coordinates: Coordinates {
                ra_deg: p.ra_deg,
                dec_deg: p.dec_deg,
                epoch: EpochDto::J2000,
            },
            rotation_deg: self
                .atlas
                .plan
                .open
                .then_some(self.atlas.plan.rotation.rem_euclid(360.)),
        };
        self.atlas_notices(ctx, ui, lang);
        let (mount, camera) = self.target_readiness();
        let live = self.atlas.nav.live;
        let connected = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.devices.mount.connected);
        let reason = connected
            .then(|| self.atlas_reason(mount, camera, lang))
            .flatten();
        let mut action = None;
        let mut buttons = |ui: &mut egui::Ui| {
            let go = if camera {
                ("atlas-center", TargetAction::Center)
            } else {
                ("targets-slew", TargetAction::Slew)
            };
            // Without a connected mount there is nothing to move.
            if connected {
                let response = ui.add_enabled(mount && live, Button::primary(lang.t(go.0)));
                let response = match reason {
                    Some(reason) => response.on_disabled_hover_text(reason),
                    None => response,
                };
                if response.clicked() {
                    action = Some(go.1);
                }
            }
            if ui
                .add(Button::secondary(lang.t("atlas-sequence")))
                .clicked()
            {
                action = Some(TargetAction::Sequence);
            }
            if ui.add(Button::secondary(lang.t("atlas-keep"))).clicked() {
                action = Some(TargetAction::Save);
            }
        };
        let ink = theme::tokens(ctx).color.ink_muted;
        let words = |ui: &mut egui::Ui| {
            ui.vertical(|ui| {
                ui.strong(&title);
                ui.add(egui::Label::new(RichText::new(&detail).color(ink)).wrap());
                if let Some(reason) = reason {
                    ui.add(egui::Label::new(RichText::new(reason).color(ink).small()).wrap());
                }
            });
        };
        if ui.available_width() >= ROOMY {
            let height = theme::tokens(ctx).size.control_height;
            let size = egui::vec2(ui.available_width(), height);
            ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                buttons(ui);
                ui.with_layout(Layout::left_to_right(Align::Center), words);
            });
        } else {
            words(ui);
            ui.horizontal_wrapped(buttons);
        }
        match action {
            Some(TargetAction::Sequence) => {
                if let Some(mosaic) = self.atlas.plan.mosaic() {
                    self.sequence.stage_mosaic(&name, &mosaic.panels);
                    self.shell.nav.area = Area::Sequence;
                } else {
                    self.apply_target_action(ctx, TargetAction::Sequence, selection);
                }
            }
            Some(action) => {
                self.atlas.kept = matches!(action, TargetAction::Save);
                self.apply_target_action(ctx, action, selection);
            }
            None => {}
        }
    }

    /// The name for a target at the middle of the map, and the title above its details.
    fn atlas_name(&self, p: Point, target: Option<&Target>, lang: Language) -> (String, String) {
        if let Some(target) = target {
            let title = match kind_name(&target.object_type, lang) {
                Some(kind) => format!("{}, {kind}", target.name),
                None => target.name.clone(),
            };
            return (target.name.clone(), title);
        }
        // The middle of a picture is called like the object in its header.
        let picture = self.atlas.plan.file.framing.as_ref();
        let picture = picture.filter(|f| data::point(&f.center) == p);
        match picture.and_then(|f| f.object_name.clone()) {
            Some(name) => (name.clone(), name),
            None => (
                map_middle(lang, p.ra_deg, p.dec_deg),
                lang.t("atlas-middle").to_owned(),
            ),
        }
    }

    /// Coordinates, height above the horizon and how long the target stays up.
    fn atlas_detail(&self, p: Point, known: bool, lang: Language) -> String {
        let mut parts = vec![format!(
            "RA {}, Dec {}",
            crate::sequence::format_ra(p.ra_deg),
            crate::sequence::format_dec(p.dec_deg)
        )];
        if let Some(h) = &self.atlas.sky.horizon {
            let [_, altitude] = h.horizontal(p);
            parts.push(if altitude < 0.0 {
                lang.t("atlas-below-horizon").to_owned()
            } else {
                tr!(lang, "atlas-altitude", degrees = lang.decimal(altitude, 0))
            });
        }
        if known
            && self.atlas.nav.live
            && let Some(visibility) = &self.visibility
        {
            let next =
                |time: Option<ferrosky_proto::Timestamp>| time.map(crate::app::tonight::clock);
            let up = self
                .atlas
                .sky
                .horizon
                .as_ref()
                .is_some_and(|h| h.horizontal(p)[1] > 0.0);
            if up && let Some(time) = next(visibility.set) {
                parts.push(tr!(lang, "atlas-visible-until", time = time));
            } else if !up && let Some(time) = next(visibility.rise) {
                parts.push(tr!(lang, "atlas-visible-from", time = time));
            }
        }
        parts.join(", ")
    }

    /// Why the telescope cannot go there now, or what is missing for centring.
    fn atlas_reason(&self, mount: bool, camera: bool, lang: Language) -> Option<&'static str> {
        let connected = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.devices.mount.connected);
        Some(lang.t(if !connected {
            "atlas-reason-mount"
        } else if !self.atlas.nav.live {
            "atlas-reason-preview"
        } else if !mount {
            "atlas-reason-busy"
        } else if !camera {
            "atlas-reason-camera"
        } else {
            return None;
        }))
    }

    /// What needs attention, above the target.
    fn atlas_notices(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, lang: Language) {
        if let Some(error) = &self.atlas.error {
            status_text(ui, Severity::Danger, error);
        }
        let tiles = &mut self.atlas.tiles;
        if tiles.enabled && tiles.fallback {
            ui.horizontal_wrapped(|ui| {
                status_text(
                    ui,
                    Severity::Warning,
                    tr!(
                        lang,
                        "atlas-survey-down",
                        survey = tiles.chosen().name.as_str()
                    ),
                );
                if ui
                    .add(Button::secondary(lang.t("atlas-survey-retry")))
                    .clicked()
                {
                    let id = tiles.chosen().id.clone();
                    tiles.choose(&id);
                }
            });
        } else if tiles.uncovered() {
            status_text(
                ui,
                Severity::Info,
                tr!(
                    lang,
                    "atlas-survey-empty",
                    survey = tiles.source().name.as_str()
                ),
            );
        }
        if !self.atlas.nav.live {
            ui.horizontal_wrapped(|ui| {
                status_text(
                    ui,
                    Severity::Warning,
                    tr!(lang, "atlas-simulation", time = self.atlas.nav.shown()),
                );
                if ui.add(Button::secondary(lang.t("atlas-now"))).clicked() {
                    self.atlas.nav_now();
                }
            });
        }
        if self.atlas.kept
            && let Some(feedback) = &self.target_library.feedback
        {
            match feedback {
                Ok(text) => status_text(ui, Severity::Success, *text),
                Err(error) => status_text(ui, Severity::Danger, error),
            };
        }
        self.target_motion_view(ctx, ui);
    }
}

impl Panel {
    /// The search field and its matches; returns the chosen one.
    fn search_panel(&mut self, ui: &mut egui::Ui, lang: Language, matches: bool) -> Option<Target> {
        let mut edit = input(
            ui,
            &mut self.text,
            FieldWidth::Default,
            lang.t("atlas-find"),
        );
        edit = edit.desired_width(ui.available_width());
        let field = ui.add(edit);
        let name = lang.t("atlas-find");
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
        if field.changed() {
            self.results = None;
            self.search = None;
            self.pick = false;
            self.typed = (self.text.trim().chars().count() > 1).then(Instant::now);
        }
        if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            if let Some(first) = self.results.as_ref().and_then(|r| r.first()) {
                return Some(first.clone());
            }
            if self.search.is_none() && !self.text.trim().is_empty() {
                self.typed = Some(Instant::now());
            }
            self.pick = true;
        }
        if !matches {
            return None;
        }
        let entries = self.results.as_ref()?;
        if entries.is_empty() {
            ui.label(lang.t("atlas-empty"));
        }
        let mut chosen = None;
        for target in entries {
            ui.separator();
            let altitude = self
                .sky
                .horizon
                .as_ref()
                .zip(target.coordinates.as_ref())
                .map(|(h, c)| h.horizontal(data::point(c))[1]);
            if entry(ui, target, altitude, lang).clicked() {
                chosen = Some(target.clone());
            }
        }
        chosen
    }

    /// The column of tools at the right.
    fn tools(&mut self, ui: &mut egui::Ui, lang: Language) {
        let width = ui.available_width();
        ui.vertical(|ui| {
            let mut drawers = vec![
                (Drawer::Layers, "atlas-layers"),
                (Drawer::Framing, "atlas-frame"),
                (Drawer::Clock, "atlas-time"),
            ];
            if self.nav.mount.is_some() || self.nav.follow {
                drawers.push((Drawer::Telescope, "atlas-telescope"));
            }
            for (drawer, key) in drawers {
                let open = self.drawer == drawer;
                if ui
                    .add(Button::secondary(lang.t(key)).width(width).active(open))
                    .clicked()
                {
                    self.drawer = if open { Drawer::Closed } else { drawer };
                    if !open && drawer == Drawer::Clock {
                        self.nav.refresh_draft();
                    }
                    if !open && drawer == Drawer::Framing {
                        // The outline stays on the map until it is removed.
                        self.plan.open = true;
                        self.nav.follow = false;
                        self.nav.playing = false;
                    }
                }
            }
            ui.horizontal(|ui| {
                let half = (width - ui.spacing().item_spacing.x) / 2.0;
                for (symbol, action, scale) in
                    [("+", "atlas-zoom-in", 0.65), ("-", "atlas-zoom-out", 1.5)]
                {
                    let label = lang.t(action);
                    let button = Button::secondary(symbol).width(half).accessible_name(label);
                    if ui.add(button).on_hover_text(label).clicked() {
                        self.zoom(scale);
                    }
                }
            });
        });
    }

    /// What the map shows. `true` when the user wants to download sky pictures.
    fn layers(&mut self, ui: &mut egui::Ui, lang: Language) -> bool {
        ui.strong(lang.t("atlas-layers"));
        let mut changed = false;
        changed |= ui
            .add(Check::new(&mut self.tiles.enabled, lang.t("atlas-dss")))
            .changed();
        if self.tiles.enabled {
            changed |= ui
                .add(Check::new(&mut self.tiles.online, lang.t("atlas-online")))
                .changed();
        }
        if changed {
            self.tiles.settle();
        }
        // Without internet there is only DSS2 Color, so there is nothing to choose.
        if self.tiles.enabled && self.tiles.online && self.tiles.sources.len() > 1 {
            let mut survey = self.tiles.chosen().id.clone();
            let options: Vec<_> = self
                .tiles
                .sources
                .iter()
                .map(|source| (source.id.clone(), source.name.as_str()))
                .collect();
            let field = Field::new(lang.t("atlas-survey")).help(lang.t("atlas-survey-help"));
            if field.choice(ui, &mut survey, &options).changed() {
                self.tiles.choose(&survey);
            }
        }
        ui.add(Check::new(&mut self.grid, lang.t("atlas-grid")));
        ui.add(Check::new(&mut self.labels, lang.t("atlas-labels")));
        ui.add(Check::new(&mut self.ground, lang.t("atlas-horizon")));
        ui.add(Check::new(
            &mut self.nav.options.horizontal,
            lang.t("atlas-horizontal"),
        ));
        ui.add(Check::new(
            &mut self.nav.options.flip,
            lang.t("atlas-mirror"),
        ));
        if self.ground && self.sky.site.is_none() {
            status_text(ui, Severity::Warning, lang.t("atlas-no-site"));
        }
        self.bearings(ui, lang);
        let mut downloads = false;
        if self.tiles.enabled {
            if self.tiles.missing > 0 && !self.tiles.busy() {
                ui.weak(lang.t("atlas-missing"));
            }
            downloads = ui.add(Button::quiet(lang.t("atlas-downloads"))).clicked();
            let source = self.tiles.source();
            ui.small(tr!(
                lang,
                "atlas-survey-credit",
                survey = source.name.as_str(),
                credit = source.attribution.as_str()
            ));
            if !source.license.is_empty() {
                ui.hyperlink_to(
                    egui::RichText::new(&source.license).small(),
                    &source.license_url,
                );
            }
        }
        ui.separator();
        downloads
    }
}

/// The Messier number of an object that carries another name.
fn designation(target: &Target) -> Option<&str> {
    std::iter::once(&target.id)
        .chain(&target.aliases)
        .map(String::as_str)
        .find(|alias| {
            alias.strip_prefix('M').is_some_and(|number| {
                let number = number.trim();
                !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
            })
        })
        .filter(|short| *short != target.name)
}

/// One match: name and kind on the left, height above the horizon on the right.
fn entry(
    ui: &mut egui::Ui,
    target: &Target,
    altitude: Option<f64>,
    lang: Language,
) -> egui::Response {
    let t = theme::tokens(ui.ctx());
    let mut text = egui::text::LayoutJob::default();
    let strong =
        egui::TextStyle::Name(theme::fonts::style::LABEL_STRONG.into()).resolve(ui.style());
    let small = egui::TextStyle::Small.resolve(ui.style());
    text.append(
        &target.name,
        0.0,
        egui::TextFormat::simple(strong, t.color.ink),
    );
    let kind = kind_name(&target.object_type, lang).unwrap_or(target.object_type.as_str());
    let line = match designation(target) {
        Some(short) => format!("\n{short}, {kind}"),
        None => format!("\n{kind}"),
    };
    text.append(
        &line,
        0.0,
        egui::TextFormat::simple(small, t.color.ink_muted),
    );
    let mut button = egui::Button::selectable(false, text)
        .wrap()
        .min_size(egui::vec2(ui.available_width(), t.size.control_height));
    if let Some(altitude) = altitude {
        let words = if altitude < 0.0 {
            lang.t("atlas-set").to_owned()
        } else {
            tr!(lang, "atlas-altitude", degrees = lang.decimal(altitude, 0))
        };
        button = button.right_text(RichText::new(words).small());
    }
    let response = ui.add_enabled(target.coordinates.is_some(), button);
    let name = &target.name;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    theme::components::focus_ring(ui, &response);
    response
}
