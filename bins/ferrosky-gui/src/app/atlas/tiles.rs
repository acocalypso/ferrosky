// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Offline-first texture loading. Texture handles stay on the GUI thread.
use super::{Uuid, View, egui};
use ferrosky_atlas::{
    render::Canvas,
    survey_gpu::{self, Textures},
};
use ferrosky_hips::{Config, Survey, Tile};
use ferrosky_proto::{SurveySource, dss2};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

const PARALLEL: usize = if cfg!(target_arch = "aarch64") { 2 } else { 4 };

/// So many failed downloads in a row mean that there is no internet.
const OFFLINE_AFTER: u8 = 3;
/// So many places without a picture are remembered.
const MAX_EMPTY: usize = 4096;

pub(super) struct Fetch {
    pub id: Uuid,
    pub key: Option<Tile>,
    pub cancelled: oneshot::Receiver<()>,
}
/// What a request brought.
pub(in crate::app) enum Loaded {
    Picture(egui::ColorImage),
    /// The survey does not cover this place.
    Empty,
    Failed,
}

pub(super) struct Tiles {
    /// The surveys of the daemon; DSS2 Color comes first and is the only one without internet.
    pub sources: Vec<SurveySource>,
    /// The survey the user chose, an index of `sources`.
    chosen: usize,
    /// The chosen survey did not answer, so DSS2 Color stands in until the user asks again.
    pub fallback: bool,
    /// Index of the survey the pictures below belong to.
    shown: usize,
    survey: Survey,
    cache: Textures<egui::TextureHandle>,
    sheet: Option<egui::TextureHandle>,
    visible: BTreeSet<Tile>,
    queue: VecDeque<Option<Tile>>,
    pending: BTreeMap<Option<Tile>, (Uuid, oneshot::Sender<()>)>,
    misses: BTreeSet<Option<Tile>>,
    /// Places the survey does not cover. They stay empty, so nobody asks again.
    empty: BTreeSet<Tile>,
    grids: BTreeMap<Tile, survey_gpu::Grid>,
    planned: Option<View>,
    retry: Instant,
    pub missing: usize,

    /// Load missing pictures from the internet; the daemon keeps them.
    pub online: bool,
    /// Failed downloads in a row. Without internet the stored pictures have to do.
    failures: u8,
    pub enabled: bool,
}

impl Default for Tiles {
    fn default() -> Self {
        Self {
            survey: geometry(&dss2()).expect("fixed DSS2 geometry"),
            sources: vec![dss2()],
            chosen: 0,
            fallback: false,
            shown: 0,
            cache: pictures(),
            sheet: None,
            visible: BTreeSet::new(),
            queue: VecDeque::new(),
            pending: BTreeMap::new(),
            misses: BTreeSet::new(),
            empty: BTreeSet::new(),
            grids: BTreeMap::new(),
            planned: None,
            retry: Instant::now(),
            missing: 0,

            // Tests must not reach out to the internet.
            online: !cfg!(test),
            failures: 0,
            enabled: true,
        }
    }
}

fn pictures() -> Textures<egui::TextureHandle> {
    let megabytes = if cfg!(target_arch = "aarch64") {
        48
    } else {
        112
    };
    Textures::new(megabytes * 1024 * 1024)
}

fn geometry(source: &SurveySource) -> Option<Survey> {
    let root = format!("/surveys/{}", source.id);
    Config::new(&source.id, &root, source.max_order)
        .validate()
        .ok()
        .filter(|_| source.tile_width == 512)
}

impl Tiles {
    /// The survey on the map, for its name and credit.
    pub fn source(&self) -> &SurveySource {
        &self.sources[self.shown]
    }

    pub fn chosen(&self) -> &SurveySource {
        &self.sources[self.chosen]
    }

    /// Take the surveys of the daemon and choose the one of the last time.
    pub fn offer(&mut self, sources: Vec<SurveySource>, wanted: Option<&str>) {
        let known = |source: &SurveySource| geometry(source).is_some();
        let sources: Vec<_> = sources.into_iter().filter(known).collect();
        if sources.first().is_some_and(|source| source.id == dss2().id) {
            self.sources = sources;
            self.shown = 0;
            self.choose(wanted.unwrap_or_default());
        }
    }

    /// Show another survey; an unknown name means DSS2 Color.
    pub fn choose(&mut self, id: &str) {
        self.chosen = self
            .sources
            .iter()
            .position(|source| source.id == id)
            .unwrap_or(0);
        self.fallback = false;
        self.failures = 0;
        self.settle();
    }

    /// Bring the pictures in line with the choice: only DSS2 Color works without internet.
    pub fn settle(&mut self) {
        let wanted = if self.online && !self.fallback {
            self.chosen
        } else {
            0
        };
        if self.shown != wanted
            && let Some(survey) = geometry(&self.sources[wanted])
        {
            self.shown = wanted;
            self.survey = survey;
            self.cache = pictures();
            self.sheet = None;
            self.empty.clear();
            self.grids.clear();
        }
        self.refresh();
    }

    /// Whether the survey has no picture at all of this part of the sky.
    pub fn uncovered(&self) -> bool {
        self.enabled
            && !self.visible.is_empty()
            && self.visible.iter().all(|tile| self.empty.contains(tile))
    }

    /// Whether requests use stored pictures only.
    pub fn offline(&self) -> bool {
        !self.online || self.failures >= OFFLINE_AFTER
    }

    pub fn busy(&self) -> bool {
        self.enabled && (!self.pending.is_empty() || !self.queue.is_empty())
    }

    pub fn refresh(&mut self) {
        self.pending.clear();
        self.planned = None;
        self.misses.clear();
        self.retry = Instant::now() + Duration::from_secs(30);
    }

    // Replan before painting, even while catalogue or old tile requests are outstanding.
    pub fn plan(&mut self, view: View) {
        if self.retry <= Instant::now() || self.misses.len() > 512 {
            self.failures = 0;
            self.refresh();
        }
        if self.planned.is_some_and(|o| {
            o.center == view.center
                && o.canvas == view.canvas
                && o.fov.to_bits() == view.fov.to_bits()
                && o.mirror == view.mirror
                && (o.rotation - view.rotation).abs() < 0.1
        }) {
            return;
        }
        if self.planned.is_none_or(|o| {
            survey_gpu::divisions(o) != survey_gpu::divisions(view)
                || o.center.frame != view.center.frame
        }) {
            self.grids.clear();
        }
        self.planned = Some(view);
        self.queue.clear();
        self.visible.clear();
        self.missing = 0;
        if !self.enabled {
            return;
        }
        if self.sheet.is_none() && !self.pending.contains_key(&None) && !self.misses.contains(&None)
        {
            self.queue.push_back(None);
        }
        let Ok(viewport) = self.survey.viewport(view, 160) else {
            return;
        };
        let Ok(preferred) = self.survey.select_order(view.fov, view.canvas[0]) else {
            return;
        };
        let mut order = preferred;
        loop {
            let Ok(keys) = viewport.discover(order, 1, |_, _| true) else {
                return;
            };
            if keys.len() <= 48 || order == 0 {
                self.visible = keys;
                break;
            }
            order -= 1;
        }
        // Dropping the sender stops requests that can no longer contribute.
        // Keep the overview and in-flight parents shared with the new view.
        self.pending
            .retain(|key, _| key.is_none_or(|t| self.visible.iter().any(|&v| is_ancestor(t, v))));
        self.grids.retain(|tile, _| self.visible.contains(tile));
        let mut ordered: Vec<_> = self.visible.iter().copied().collect();
        if let Some(camera) = ferrosky_atlas::Projection::new(view) {
            ordered.sort_by_cached_key(|&tile| {
                self.survey
                    .direction(tile, 0.5, 0.5, view.center.frame)
                    .ok()
                    .and_then(|p| camera.project(p))
                    .map_or(u64::MAX, |[x, y]| {
                        (x - f64::from(view.canvas[0]) / 2.)
                            .hypot(y - f64::from(view.canvas[1]) / 2.)
                            .to_bits()
                    })
            });
        }
        for tile in ordered {
            if self.misses.contains(&Some(tile)) {
                self.missing += 1;
            }
            self.schedule(tile);
        }
    }

    fn schedule(&mut self, mut tile: Tile) {
        loop {
            let key = Some(tile);
            if self.empty.contains(&tile)
                || self.cache.get(tile).is_some()
                || self.pending.contains_key(&key)
                || self.queue.contains(&key)
            {
                return;
            }
            if !self.misses.contains(&key) {
                self.queue.push_back(key);
                return;
            }
            let Some(parent) = tile.parent() else { return };
            if !self.offline() || self.sheet.is_some() && parent.order() <= 3 {
                return;
            }
            tile = parent;
        }
    }

    pub fn next(&mut self) -> Option<Fetch> {
        if self.pending.len() >= PARALLEL || !self.enabled {
            return None;
        }
        let key = self.queue.pop_front()?;
        let (sender, cancelled) = oneshot::channel();
        let id = Uuid::now_v7();
        self.pending.insert(key, (id, sender));
        Some(Fetch { id, key, cancelled })
    }

    pub fn finish(&mut self, ctx: &egui::Context, id: Uuid, tile: Option<Tile>, data: Loaded) {
        if self
            .pending
            .get(&tile)
            .is_none_or(|(token, _)| *token != id)
        {
            return;
        }
        self.pending.remove(&tile);
        match (data, tile) {
            (Loaded::Picture(data), _) => {
                self.failures = 0;
                let bytes = data.pixels().len() * 4;
                let name = format!("{} {tile:?}", self.source().id);
                let texture = ctx.load_texture(name, data, egui::TextureOptions::LINEAR);
                if let Some(tile) = tile {
                    self.cache.insert(tile, texture, bytes);
                } else {
                    self.sheet = Some(texture);
                }
            }
            (Loaded::Empty, Some(tile)) => {
                self.failures = 0;
                if self.empty.len() >= MAX_EMPTY {
                    self.empty.clear();
                }
                self.empty.insert(tile);
            }
            (Loaded::Failed | Loaded::Empty, _) => self.failed(tile),
        }
        ctx.request_repaint();
    }

    fn failed(&mut self, tile: Option<Tile>) {
        self.misses.insert(tile);
        if !self.offline() {
            self.failures += 1;
            if self.offline() {
                if self.shown == 0 {
                    // Ask again for what is stored on the computer.
                    self.refresh();
                } else {
                    self.fallback = true;
                    self.failures = 0;
                    self.settle();
                }
                return;
            }
        }
        if let Some(t) = tile {
            if self.visible.contains(&t) {
                self.missing += 1;
            }
            if self.visible.iter().any(|&v| is_ancestor(t, v)) {
                self.schedule(t);
            }
        }
    }

    pub fn draw(&mut self, canvas: &Canvas<'_>, view: View, night: bool) {
        if !self.enabled {
            return;
        }
        let color = ferrosky_atlas::render::texture_tint(night);
        for &tile in &self.visible {
            let mut parent = tile;
            let mut base = [0., 0.];
            let mut scale = [1., 1.];
            let texture = loop {
                if let Some(texture) = self.cache.get(parent) {
                    break Some(texture.id());
                }
                if parent.order() == 0
                    && let Some(sheet) = &self.sheet
                {
                    let face = parent.index().to_le_bytes()[0];
                    for (axis, cell) in [face % 4, face / 4].into_iter().enumerate() {
                        let side = [4., 3.][axis];
                        base[axis] = (base[axis] + f32::from(cell)) / side;
                        scale[axis] /= side;
                    }
                    break Some(sheet.id());
                }
                let Some(next) = parent.parent() else {
                    break None;
                };
                let id = parent.index().to_le_bytes()[0];
                for (axis, bit) in [(id >> 1) & 1, id & 1].into_iter().enumerate() {
                    base[axis] = f32::midpoint(base[axis], f32::from(bit));
                    scale[axis] *= 0.5;
                }
                parent = next;
            };
            let Some(texture) = texture else {
                continue;
            };
            self.grids
                .entry(tile)
                .or_insert_with(|| survey_gpu::Grid::new(&self.survey, view, tile))
                .paint(canvas, texture, [base, scale], color);
        }
    }
}

fn is_ancestor(parent: Tile, mut tile: Tile) -> bool {
    while tile.order() > parent.order() {
        let Some(next) = tile.parent() else {
            return false;
        };
        tile = next;
    }
    parent == tile
}

// Repack the 768 NESTED thumbnails into twelve continuous base faces once.
// Any order can then sample the preview using the same parent UV transform.
fn repack(sheet: &image::RgbImage) -> image::RgbImage {
    let side = sheet.width() / 27;
    let mut faces = image::RgbImage::new(32 * side, 24 * side);
    for id in 0..768_u32 {
        let face = id / 64;
        let compact = |bits: u32| (bits & 1) | ((bits >> 1) & 2) | ((bits >> 2) & 4);
        let x = (face % 4 * 8 + compact(id >> 1)) * side;
        let y = (face / 4 * 8 + compact(id)) * side;
        let src = image::imageops::crop_imm(sheet, id % 27 * side, id / 27 * side, side, side);
        image::imageops::replace(&mut faces, &*src, i64::from(x), i64::from(y));
    }
    faces
}

pub(super) async fn load(
    client: &ferrosky_client::Client,
    survey: &str,
    key: Option<Tile>,
    offline: bool,
) -> Loaded {
    let answer = match key {
        Some(t) => {
            client
                .survey_tile(survey, t.order(), t.index(), offline)
                .await
        }
        None => client.survey_allsky(survey, offline).await,
    };
    let bytes = match answer {
        Ok(bytes) => bytes,
        Err(error) if error.reason() == Some("survey-empty") => return Loaded::Empty,
        Err(_) => return Loaded::Failed,
    };
    decode(key, bytes)
        .await
        .map_or(Loaded::Failed, Loaded::Picture)
}

async fn decode(
    key: Option<Tile>,
    bytes: impl AsRef<[u8]> + Send + 'static,
) -> Option<egui::ColorImage> {
    tokio::task::spawn_blocking(move || {
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(2048);
        limits.max_image_height = Some(2048);
        reader.limits(limits);
        let decoded = reader.decode().ok()?;
        let [w, h] = [decoded.width(), decoded.height()];
        if (key.is_some() && (w != 512 || h != 512))
            || (key.is_none() && (w % 27 != 0 || w / 27 * 29 != h || w / 27 > 64))
        {
            return None;
        }
        let rgb = decoded.into_rgb8();
        let rgb = if key.is_none() { repack(&rgb) } else { rgb };
        Some(egui::ColorImage::from_rgb(
            [rgb.width() as usize, rgb.height() as usize],
            rgb.as_raw(),
        ))
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn view(fov: f64) -> View {
        View {
            center: ferrosky_atlas::j2000(83.818_666, -5.389_666),
            fov,
            rotation: 7.,
            mirror: true,
            canvas: [1676, 640],
        }
    }

    #[test]
    fn fast_zoom_replaces_old_queue_without_duplicate_io() {
        let mut tiles = Tiles::default();
        tiles.plan(view(2.));
        let mut sheet = tiles.next().unwrap();
        assert_eq!(sheet.key, None);
        let mut stale = tiles.next().unwrap();
        // The first two fetches are taken above; arm64 runs only two at once.
        let more = std::iter::from_fn(|| tiles.next())
            .take(PARALLEL - 2)
            .count();
        assert_eq!(more, PARALLEL - 2);
        assert!(tiles.next().is_none());
        let old = stale.key.unwrap();
        tiles.plan(view(12.78));
        assert!(!tiles.visible.contains(&old));
        assert!(
            tiles
                .queue
                .iter()
                .flatten()
                .all(|t| tiles.visible.contains(t))
        );
        let ctx = egui::Context::default();
        assert_eq!(
            stale.cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );
        assert_eq!(
            sheet.cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );
        tiles.finish(&ctx, stale.id, Some(old), Loaded::Failed);
        assert_eq!(tiles.missing, 0);
        let next = tiles.next().unwrap().key.unwrap();
        assert!(tiles.visible.contains(&next));
        tiles.plan(view(12.79));
        assert!(tiles.queue.iter().all(|t| !tiles.pending.contains_key(t)));
        tiles.plan(view(150.));
        assert!(tiles.visible.iter().all(|t| t.order() < 3));
        assert!(!tiles.visible.is_empty());
    }

    #[test]
    fn allsky_faces_preserve_nested_axes() {
        let sheet = image::RgbImage::from_fn(27, 29, |x, y| {
            let [lo, hi, ..] = (y * 27 + x).to_le_bytes();
            image::Rgb([lo, hi, 0])
        });
        let faces = repack(&sheet);
        for id in 0..768_u32 {
            let mut t = Tile::new(3, u64::from(id)).unwrap();
            let (mut x, mut y) = (0, 0);
            for shift in 0..3 {
                let bits = u32::from(t.index().to_le_bytes()[0]);
                x += ((bits >> 1) & 1) << shift;
                y += (bits & 1) << shift;
                t = t.parent().unwrap();
            }
            assert_eq!(
                faces.get_pixel(id / 64 % 4 * 8 + x, id / 256 * 8 + y),
                sheet.get_pixel(id % 27, id / 27)
            );
        }
    }

    #[test]
    #[ignore = "requires local DSS2 Allsky and a wgpu adapter"]
    fn zoom_preview_without_any_detail_tiles() {
        use super::super::{Language, Panel};
        use crate::test_window::BuildCtx;
        use egui_kittest::{
            Harness,
            wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
        };
        let root = std::path::PathBuf::from(std::env::var_os("FERROSKY_ZOOM_TEST").unwrap());
        let rgb = repack(
            &image::open(root.join("zoom-allsky.jpg"))
                .unwrap()
                .into_rgb8(),
        );
        let mut sheet = Some(egui::ColorImage::from_rgb([2048, 1536], rgb.as_raw()));
        let mut panel = Panel {
            grid: false,
            view: view(2.),
            ..Panel::default()
        };
        let mut h = Harness::builder()
            .with_size([1692., 656.])
            .with_render_cursor(false)
            .renderer(WgpuTestRenderer::from_render_state(create_render_state(
                default_wgpu_setup(),
                eframe::egui_wgpu::RendererOptions::PREDICTABLE,
            )))
            .build_ctx_state(
                |ctx, p| {
                    if let Some(data) = sheet.take() {
                        p.tiles.plan(p.view);
                        let sheet = p.tiles.next().unwrap();
                        p.tiles.finish(ctx, sheet.id, None, Loaded::Picture(data));
                    }
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        p.chart(ui, Language::English, false, None, 640.);
                    });
                },
                &mut panel,
            );
        for fov in [2., 12.78, 45., 100., 150.] {
            h.state_mut().view.fov = fov;
            h.run_steps(1);
            let tiles = &h.state().tiles;
            assert!(!tiles.visible.is_empty());
            assert_eq!(tiles.grids.len(), tiles.visible.len());
            assert_eq!(tiles.cache.bytes(), 0);
            h.render()
                .unwrap()
                .save(root.join(format!("zoom-{fov}.png")))
                .unwrap();
        }
    }

    #[test]
    fn another_survey_falls_back_to_the_default_and_keeps_the_choice() {
        let ctx = egui::Context::default();
        let mut tiles = Tiles {
            online: true,
            ..Tiles::default()
        };
        tiles.offer(ferrosky_proto::surveys(), Some("panstarrs-color"));
        assert_eq!(tiles.source().id, "panstarrs-color");
        assert_eq!(tiles.source().max_order, 11);
        // A place without pictures is no fault, and nobody asks for it twice.
        tiles.plan(view(2.));
        let _sheet = tiles.next().unwrap();
        let hole = tiles.next().unwrap();
        tiles.finish(&ctx, hole.id, hole.key, Loaded::Empty);
        assert_eq!((tiles.failures, tiles.missing), (0, 0));
        tiles.schedule(hole.key.unwrap());
        assert!(!tiles.queue.contains(&hole.key));
        assert!(!tiles.uncovered());
        tiles.empty = tiles.visible.clone();
        assert!(tiles.uncovered());
        tiles.empty.clear();
        // Three failures in a row: DSS2 Color takes over, still from the internet.
        tiles.settle();
        tiles.plan(view(2.));
        for _ in 0..3 {
            assert!(!tiles.fallback);
            let fetch = tiles.next().unwrap();
            tiles.finish(&ctx, fetch.id, fetch.key, Loaded::Failed);
        }
        assert!(tiles.fallback && !tiles.offline());
        assert_eq!(tiles.source().id, "dss2-color");
        assert_eq!(tiles.chosen().id, "panstarrs-color");
        tiles.choose("panstarrs-color");
        assert_eq!(tiles.source().id, "panstarrs-color");
        // Without internet only the default has stored pictures.
        tiles.online = false;
        tiles.settle();
        assert_eq!(tiles.source().id, "dss2-color");
        tiles.choose("gone");
        assert_eq!(tiles.chosen().id, "dss2-color");
        // A list without the default is no list of this program.
        tiles.offer(ferrosky_proto::surveys().split_off(1), None);
        assert_eq!(tiles.sources.len(), 6);
    }

    #[test]
    fn offline_zoom_uses_lower_levels_once_per_parent() {
        let ctx = egui::Context::default();
        let mut tiles = Tiles::default();
        for index in 0..4 {
            let t = Tile::new(6, index).unwrap();
            tiles.visible.insert(t);
            tiles.queue.push_front(Some(t));
            let fetch = tiles.next().unwrap();
            tiles.finish(&ctx, fetch.id, Some(t), Loaded::Failed);
        }
        let parent = Tile::new(5, 0).unwrap();
        assert_eq!(tiles.queue, VecDeque::from([Some(parent)]));
        let fetch = tiles.next().unwrap();
        tiles.finish(
            &ctx,
            fetch.id,
            Some(parent),
            Loaded::Picture(egui::ColorImage::from_rgb([1, 1], &[0; 3])),
        );
        assert!(tiles.cache.get(parent).is_some());
        assert!(tiles.next().is_none());
    }
}
