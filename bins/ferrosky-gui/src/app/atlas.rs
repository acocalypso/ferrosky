// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Dedicated Celestia Atlas workspace.
mod data;
mod file;
mod framing;
mod navigation;
mod overlay;
mod packs;
#[cfg(test)]
mod picture_tests;
mod tiles;
use super::{App, Area, Update, targets_panel::TargetAction};
use crate::{
    network::Target,
    targets::Selection,
    theme::{
        self,
        components::{Button, Severity, status_text},
    },
    ui_preferences::Language,
};
use eframe::egui::{self, Key};
use ferrosky_atlas::{
    Point, Projection, View, j2000,
    render::{Frame, Ink, Kind, Object, Scene},
};
use ferrosky_proto::{Coordinates, EpochDto, Uuid, framing::Mosaic};
use std::time::{Duration, Instant};

pub(super) enum Reply {
    Observer(Uuid, Option<data::Observer>),
    Mount(Uuid, Option<Point>),
    Pack(Uuid, Result<packs::ResultData, String>),
    Sky(Uuid, Result<Box<data::Sky>, String>),
    Search(Uuid, Result<Vec<Target>, String>),
    Image(Uuid, Option<ferrosky_hips::Tile>, tiles::Loaded),
    Plan(Uuid, Result<Mosaic, String>, bool),
    /// The surveys and the file roots of the daemon.
    Offer(Uuid, Vec<ferrosky_proto::SurveySource>, Vec<String>),
    File(Uuid, file::Event),
    /// Nothing to show.
    Done,
}

/// The tool whose panel is open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Drawer {
    Closed,
    Layers,
    Framing,
    Clock,
    Telescope,
}

/// Whether the site is known. The map waits for it: drawn before, the picture would jump to the
/// horizon a moment later.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Observer {
    Unknown,
    Asked,
    Settled,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of one panel"
)]
pub(super) struct Panel {
    view: View,
    nav: navigation::Navigation,
    sky: data::Sky,
    packs: packs::Packs,
    tiles: tiles::Tiles,
    grid: bool,
    labels: bool,
    ground: bool,
    text: String,
    results: Option<Vec<Target>>,
    search: Option<Uuid>,
    /// When the text last changed and no search has started for it.
    typed: Option<Instant>,
    /// Enter was pressed: take the first match.
    pick: bool,
    drawer: Drawer,
    observer: Observer,
    /// A target or view was chosen, so the start view must not replace it.
    placed: bool,
    /// The last action kept a target; show its result.
    kept: bool,
    plan: framing::Planner,
    session: Uuid,
    request: Option<Uuid>,
    next: Instant,
    error: Option<String>,
    last_view: Option<View>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            view: View {
                center: j2000(83.818_666_666_666_64, -5.389_666_666_666_667),
                canvas: [800, 450],
                rotation: 0.,
                fov: 15.,
                mirror: true,
            },
            nav: navigation::Navigation::default(),
            sky: data::Sky::default(),
            packs: packs::Packs::default(),
            tiles: tiles::Tiles::default(),
            grid: true,
            labels: true,
            ground: true,
            text: String::new(),
            search: None,
            results: None,
            typed: None,
            pick: false,
            drawer: Drawer::Closed,
            observer: Observer::Unknown,
            placed: false,
            kept: false,
            plan: framing::Planner::default(),
            session: Uuid::now_v7(),
            request: None,
            next: Instant::now(),
            error: None,
            last_view: None,
        }
    }
}

impl Panel {
    #[cfg(test)]
    pub(super) fn loaded(&self) -> bool {
        self.request.is_none() && !self.sky.objects.is_empty()
    }

    #[cfg(test)]
    pub(super) fn set_grid(&mut self, columns: u32, rows: u32) {
        self.plan.set_grid(columns, rows);
    }

    pub(super) fn center_on(&mut self, c: &Coordinates, name: &str) {
        self.nav.follow = false;
        self.nav.playing = false;
        self.placed = true;
        self.kept = false;
        name.clone_into(&mut self.plan.name);
        self.view.center = data::point(c);
        self.results = None;
        self.typed = None;
        self.plan.file.forget();
        self.plan.clear();
    }

    /// Move to a chosen target and show it at a useful size.
    fn show_target(&mut self, target: &Target) {
        let Some(c) = &target.coordinates else {
            return;
        };
        self.center_on(c, &target.name);
        let object = target.size_arcmin.unwrap_or_default() / 60.;
        let camera = self.sky.field.map_or(2., |field| field.diagonal_deg);
        let wanted = (object * 3.).max(camera * 2.).clamp(0.5, 60.);
        if self.view.fov > wanted * 2. || self.view.fov < object {
            self.view.fov = wanted;
        }
    }

    /// The first view: the chosen target, else what stands high in the south.
    fn start_view(&mut self, selected: Option<Point>) {
        if self.placed {
            return;
        }
        self.placed = true;
        if let Some(point) = selected {
            self.view.center = point;
        } else if let Some(h) = &self.sky.horizon
            && h.horizontal(self.view.center)[1] < 15.
        {
            self.view.center = h.direction(180., 45.);
            self.view.fov = 60.;
        }
    }

    fn zoom(&mut self, factor: f64) {
        self.view.fov = (self.view.fov * factor).clamp(0.05, 150.);
    }

    fn input(&mut self, ui: &egui::Ui, response: &egui::Response) {
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        if response.hovered() {
            let pinch = ui.input(egui::InputState::zoom_delta);
            if (pinch - 1.).abs() > f32::EPSILON {
                self.zoom(1. / f64::from(pinch));
            }
            let scroll = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
            if scroll.abs() > 0.01 {
                self.zoom((-f64::from(scroll) * 0.004).exp());
            }
        }
        let mut shift = response.drag_delta();
        if response.has_focus() {
            ui.input(|i| {
                for (key, x, y) in [
                    (Key::ArrowLeft, 40., 0.),
                    (Key::ArrowRight, -40., 0.),
                    (Key::ArrowUp, 0., 40.),
                    (Key::ArrowDown, 0., -40.),
                ] {
                    if i.key_pressed(key) {
                        shift += egui::vec2(x, y);
                    }
                }
                if i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals) {
                    self.zoom(0.7);
                }
                if i.key_pressed(Key::Minus) {
                    self.zoom(1.4);
                }
            });
        }
        if shift != egui::Vec2::ZERO
            && let Some(p) = Projection::new(self.view)
        {
            self.nav.follow = false;
            self.plan.name.clear();
            self.view.center = p.unproject([
                f64::from(response.rect.width() / 2. - shift.x),
                f64::from(response.rect.height() / 2. - shift.y),
            ]);
            self.plan.clear();
        }
    }

    fn chart(
        &mut self,
        ui: &mut egui::Ui,
        lang: Language,
        night: bool,
        selection: Option<Point>,
        height: f32,
    ) -> Option<Target> {
        let available = ui.available_width();
        let size = egui::vec2(available, height);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Unknown, true, lang.t("atlas-chart"))
        });
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let canvas = [size.x.round().max(1.) as u32, size.y.round().max(1.) as u32];
        self.view.canvas = canvas;
        let t = theme::tokens(ui.ctx());
        if self.observer != Observer::Settled {
            ui.painter().rect_filled(rect, 0., t.color.viewport);
            egui::Spinner::new().paint_at(
                ui,
                egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(t.text.label)),
            );
            return None;
        }
        self.input(ui, &response);
        self.orient();
        self.tiles.plan(self.view);
        let cursor = response
            .hover_pos()
            .or_else(|| response.has_focus().then_some(rect.center()));
        let frames = self.plan.frames(self.view.center, self.sky.field);
        let scene = Scene {
            view: self.view,
            ink: Ink {
                night,
                accent: t.color.accent,
                muted: t.color.ink_muted,
                font: t.text.caption,
            },
            objects: &self.sky.objects,
            lines: &self.sky.lines,
            grid: self.grid,
            labels: self.labels,
            // Looking below the horizon, the ground would hide everything.
            horizon: self
                .sky
                .horizon
                .as_ref()
                .filter(|h| self.ground && h.horizontal(self.view.center)[1] > -2.),
            selected: selection,
            mount: self.nav.mount,
            frames: &frames,
        };
        let sensor = self.sensor();
        let outline = self.plan.outline(self.sky.field);
        let picked = scene.draw(
            ui.painter(),
            rect,
            cursor,
            |c| self.tiles.draw(c, self.view, night),
            |c| {
                self.packs.draw(c, scene.horizon, night);
                if let Some(frame) = sensor {
                    c.sensor(frame);
                }
                if let Some(frame) = outline {
                    c.outline(frame);
                }
            },
        );
        // Loading must never wrap the toolbar and shift the actions under the pointer.
        if self.request.is_some() || self.search.is_some() || self.tiles.busy() {
            let side = t.text.label;
            egui::Spinner::new().paint_at(
                ui,
                egui::Rect::from_min_size(
                    rect.center_top() + egui::vec2(0., t.space.region),
                    egui::Vec2::splat(side),
                ),
            );
        }
        if response.clicked() || response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            if let Some(target) = picked.and_then(|index| self.sky.targets.get(index)) {
                return Some(target.clone());
            }
            if let Some(pixel) = cursor
                && let Some(p) = Projection::new(self.view)
            {
                let offset = pixel - rect.min;
                self.nav.follow = false;
                self.plan.name.clear();
                self.view.center = p.unproject([f64::from(offset.x), f64::from(offset.y)]);
                self.plan.clear();
            }
        }
        None
    }
}

impl App {
    pub(super) fn apply_atlas(&mut self, ctx: &egui::Context, reply: Reply) {
        let panel = &mut self.atlas;
        match reply {
            Reply::Observer(id, observer) if id == panel.session => {
                panel.observer = Observer::Settled;
                panel.sky.site = observer;
                panel.reproject(false);
                let selected = self
                    .selected
                    .as_ref()
                    .and_then(|t| t.coordinates.as_ref())
                    .map(data::point);
                panel.start_view(selected);
                panel.next = Instant::now();
            }
            Reply::Mount(id, point) if panel.nav.pending == Some(id) => panel.receive_mount(point),
            Reply::Pack(id, result) if id == panel.session => self.pack_reply(ctx, result),
            Reply::Sky(id, result) if panel.request == Some(id) => {
                panel.request = None;
                match result {
                    Ok(mut sky) => {
                        if sky.site.is_none() {
                            sky.site = panel.sky.site.take();
                        }
                        panel.sky = *sky;
                        panel.reproject(false);
                        panel.error = None;
                    }
                    Err(e) => panel.error = Some(e),
                }
            }
            Reply::Image(id, key, image) => {
                panel.tiles.finish(ctx, id, key, image);
            }
            Reply::Search(id, result) if panel.search == Some(id) => {
                panel.search = None;
                match result {
                    Ok(targets) => {
                        panel.error = None;
                        let first = targets.iter().find(|t| t.coordinates.is_some()).cloned();
                        panel.results = Some(targets);
                        if std::mem::take(&mut panel.pick)
                            && let Some(target) = first
                        {
                            self.atlas_select(ctx, target);
                        }
                    }
                    Err(e) => panel.error = Some(e),
                }
            }
            Reply::Plan(id, result, saved) if panel.plan.request == Some(id) => {
                panel.plan.request = None;
                match result {
                    Ok(plan) => {
                        panel.plan.saved = saved;
                        panel.plan.result = Some(plan);
                        panel.error = None;
                    }
                    Err(e) => panel.error = Some(e),
                }
            }
            Reply::Offer(id, sources, roots) if id == panel.session => {
                let wanted = self.interface.atlas_survey.as_deref();
                panel.tiles.offer(sources, wanted);
                panel.plan.file.roots = roots;
            }
            Reply::File(id, event) => self.file_reply(ctx, id, event),
            _ => {}
        }
    }

    fn atlas_tick(&mut self, ctx: &egui::Context) {
        let Some(client) = self.client.clone() else {
            self.atlas.observer = Observer::Settled;
            return;
        };
        if self.atlas.observer == Observer::Unknown {
            self.atlas.observer = Observer::Asked;
            let id = self.atlas.session;
            let client = client.clone();
            self.dispatch(ctx, async move {
                Update::Atlas(Box::new(Reply::Observer(id, data::observe(&client).await)))
            });
            let client = self.client.clone();
            self.dispatch(ctx, async move {
                let (mut sources, mut roots) = (Vec::new(), Vec::new());
                if let Some(client) = client {
                    let answers = tokio::join!(client.survey_sources(), client.file_roots());
                    sources = answers.0.unwrap_or_default();
                    roots = answers.1.map_or_default(|found| found.roots);
                }
                Update::Atlas(Box::new(Reply::Offer(id, sources, roots)))
            });
        }
        if self.atlas.observer != Observer::Settled {
            return;
        }
        let now = Instant::now();
        let view = self.atlas.view;
        let old = self.atlas.last_view;
        if old.is_none_or(|o| {
            o.center != view.center
                || o.canvas != view.canvas
                || o.fov.to_bits() != view.fov.to_bits()
                || o.mirror != view.mirror
        }) {
            self.atlas.last_view = Some(view);
            // Reuse catalogue objects during continuous navigation. Playback
            // schedules its own refresh and imagery follows input immediately.
            if !self.atlas.nav.playing {
                self.atlas.next = now + Duration::from_millis(180);
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        if self.atlas.request.is_none() && now >= self.atlas.next {
            self.atlas.next = now + Duration::from_secs(30);
            ctx.request_repaint_after(Duration::from_secs(30));
            let id = Uuid::now_v7();
            self.atlas.request = Some(id);
            let at = self.atlas.nav.at;
            let client = client.clone();
            self.dispatch(ctx, async move {
                let result = data::Sky::load(&client, view, at)
                    .await
                    .map(Box::new)
                    .map_err(|e| crate::i18n::client_error_text(&e));
                Update::Atlas(Box::new(Reply::Sky(id, result)))
            });
        }
        while let Some(tiles::Fetch { id, key, cancelled }) = self.atlas.tiles.next() {
            let client = client.clone();
            let offline = self.atlas.tiles.offline();
            let survey = self.atlas.tiles.source().id.clone();
            self.dispatch(ctx, async move {
                let result = tokio::select! {
                    biased;
                    _=cancelled=>tiles::Loaded::Failed,
                    image=tiles::load(&client,&survey,key,offline)=>image,
                };
                Update::Atlas(Box::new(Reply::Image(id, key, result)))
            });
        }
    }

    fn atlas_select(&mut self, ctx: &egui::Context, target: Target) {
        self.atlas.show_target(&target);
        self.select_target(ctx, target);
    }

    /// The map fills the page; everything else floats over it.
    pub(super) fn atlas_panel(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let lang = self.interface.language;
        self.poll_mount(ctx);
        self.atlas.advance(ctx);
        self.atlas_find(ctx);
        self.atlas_packs(ctx);
        let map = ui.available_rect_before_wrap();
        let selected = self
            .selected
            .as_ref()
            .and_then(|t| t.coordinates.as_ref())
            .map(data::point);
        let night = self.theme == theme::Theme::Night;
        if let Some(target) = self.atlas.chart(ui, lang, night, selected, map.height()) {
            self.atlas_select(ctx, target);
        }
        self.atlas_tick(ctx);
        self.atlas_mosaic(ctx);
        self.atlas_overlay(ctx, map, lang);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Area, tests as app_tests};
    use super::{Observer, Panel};
    use crate::test_window::BuildCtx;
    use crate::theme::Theme;
    use crate::ui_preferences::Language;
    use eframe::egui;
    use egui::Key;
    use egui_kittest::{Harness, kittest::Queryable};
    use std::time::{Duration, Instant};

    #[test]
    fn atlas_landscape_and_center_with_simulated_mount() {
        use ferrosky_proto::{DeviceKindDto, JobState};
        let (daemon, mut app, ctx, _profile, _temp) = app_tests::workstation_fixture();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let client = app.client.clone().unwrap();
            app.runtime.block_on(async {
                let wait = Duration::from_secs(30);
                client
                    .connect_and_wait(DeviceKindDto::Mount, Some("sim:mount"), wait)
                    .await
                    .unwrap();
                assert!(
                    client
                        .landscapes()
                        .await
                        .unwrap()
                        .iter()
                        .any(|id| id == "touchnstars")
                );
                assert!(client.landscape_properties("touchnstars").await.is_ok());
                let mut src = image::RgbaImage::new(64, 32);
                for (_, y, p) in src.enumerate_pixels_mut() {
                    if y >= 16 {
                        *p = image::Rgba([140, 90, 70, 255]);
                    }
                }
                let mut bytes = std::io::Cursor::new(Vec::new());
                src.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
                let job = client
                    .install_landscape(bytes.into_inner().into())
                    .await
                    .unwrap();
                assert_eq!(
                    client.wait_job(job.id, wait).await.unwrap().state,
                    JobState::Succeeded
                );
                assert!(client.landscape_tile("custom", 12).await.is_err());
                let tile = client.landscape_tile("custom", 8).await.unwrap();
                assert_eq!(image::load_from_memory(&tile).unwrap().width(), 256);
                assert_eq!(
                    image::load_from_memory(&client.landscape_sheet("custom").await.unwrap())
                        .unwrap()
                        .height(),
                    768
                );
            });
            app.shell.nav.area = Area::Atlas;
            app_tests::pump(&mut app, &ctx, "mount and camera", |a| {
                a.target_readiness() == (true, true)
            });
            let lang = app.interface.language;
            let mut init = true;
            let mut h = Harness::builder().with_size([1280., 720.]).build_ctx_state(
                |ctx, app| {
                    if std::mem::take(&mut init) {
                        app.theme.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        app.show(&mut crate::test_window::root(ctx));
                    }
                },
                &mut app,
            );
            h.run_steps(3);
            h.get_by_label(lang.t("atlas-center")).click();
            h.run_steps(3);
            drop(h);
            app_tests::pump_for(
                &mut app,
                &ctx,
                "atlas center",
                Duration::from_secs(90),
                |a| a.target_motion.feedback.is_some(),
            );
            assert!(
                app.target_motion.feedback.as_ref().unwrap().is_ok(),
                "{:?}",
                app.target_motion.feedback
            );
            app.runtime
                .block_on(app.sequence.exercise_atlas_mosaic(&client));
        }));
        app_tests::runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
    /// The sky picture trembled on the first visit: a line about missing pictures came and went
    /// below the map, and every change of its size asked for the pictures again.
    #[test]
    fn the_map_keeps_its_size_while_pictures_load() {
        let (daemon, mut app, _ctx, _profile, _temp) = app_tests::workstation_fixture();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for size in [[810., 550.], [1280., 720.], [1900., 1000.]] {
                app.atlas = Panel::default();
                app.shell.nav.area = Area::Atlas;
                let mut init = true;
                let mut h = Harness::builder().with_size(size).build_ctx_state(
                    |ctx, app| {
                        if std::mem::take(&mut init) {
                            app.theme.apply(ctx);
                            ctx.request_repaint();
                        } else {
                            app.show(&mut crate::test_window::root(ctx));
                        }
                    },
                    &mut app,
                );
                h.run_steps(4);
                let mut seen = vec![h.state().atlas.view.canvas];
                for _ in 0..150 {
                    h.run_steps(1);
                    let canvas = h.state().atlas.view.canvas;
                    if seen.last() != Some(&canvas) {
                        seen.push(canvas);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                assert_eq!(
                    seen.len(),
                    1,
                    "{size:?}: the map changed its size: {seen:?}"
                );
            }
        }));
        app_tests::runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
    #[test]
    fn atlas_workspace_keyboard() {
        let (daemon, mut app, _ctx, _profile, _temp) = app_tests::workstation_fixture();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for theme in [Theme::Day, Theme::Dark, Theme::Night] {
                for lang in [Language::German, Language::English] {
                    app.theme = theme;
                    app.interface.language = lang;
                    app.shell.nav.area = Area::Settings;
                    for size in [[810., 550.], [1280., 720.]] {
                        app.atlas = Panel::default();
                        let mut init = true;
                        let mut h = Harness::builder().with_size(size).build_ctx_state(
                            |ctx, app| {
                                if std::mem::take(&mut init) {
                                    app.theme.apply(ctx);
                                    ctx.request_repaint();
                                } else {
                                    app.show(&mut crate::test_window::root(ctx));
                                }
                            },
                            &mut app,
                        );

                        h.run_steps(3);
                        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Num6);
                        h.run_steps(3);
                        assert_eq!(h.state().shell.nav.area, Area::Atlas);
                        // The map waits for the site.
                        let start = Instant::now();
                        while h.state().atlas.observer != Observer::Settled {
                            assert!(start.elapsed() < Duration::from_secs(30), "no site");
                            std::thread::sleep(Duration::from_millis(10));
                            h.step();
                        }
                        h.run_steps(3);
                        let button = h.get_by_label(lang.t("atlas-sequence")).rect();
                        assert!(
                            button.bottom() <= size[1] && button.right() <= size[0],
                            "{button:?} {size:?}"
                        );
                        let chart = lang.t("atlas-chart");
                        let rect = h.get_by_label(chart).rect();
                        assert!(
                            rect.width() > 350.
                                && rect.left() >= 0.
                                && rect.right() <= size[0]
                                && rect.bottom() <= size[1],
                            "{lang:?} {rect:?} {size:?}"
                        );
                        h.get_by_label(chart).click();
                        h.run_steps(3);
                        let before = h.state().atlas.view;
                        h.key_press(Key::Plus);
                        h.run_steps(2);
                        assert!(h.state().atlas.view.fov < before.fov);
                        h.key_press(Key::ArrowLeft);
                        h.run_steps(2);
                        assert_ne!(h.state().atlas.view.center, before.center);
                        h.get_by_label(lang.t("atlas-layers")).click();
                        h.run_steps(3);
                        assert_eq!(h.query_all_by_label(lang.t("atlas-online")).count(), 1);
                        h.get_by_label(lang.t("atlas-time")).click();
                        h.run_steps(3);
                        h.get_by_label("+1 h").click();
                        h.run_steps(3);
                        assert!(!h.state().atlas.nav.live);
                        h.get_by_label(lang.t("atlas-now")).click();
                        h.run_steps(3);
                        assert!(h.state().atlas.nav.live);
                    }
                }
            }
        }));
        app_tests::runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
}
