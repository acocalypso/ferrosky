// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Explicit upload and local foreground selection. No network catalog required.
use super::{App, Button, Language, Observer, Reply, Update, egui};
use crate::i18n::client_error_text;
use crate::theme::components::Field;
use ferrosky_client::Client;
use ferrosky_proto::{Job, JobState};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Packs {
    pending: bool,
    ids: Option<Vec<String>>,
    selected: Option<String>,
    /// The user chose the plain horizon.
    plain: bool,
    texture: Option<egui::TextureHandle>,
    offset: f64,
    mask: Option<Arc<[u8]>>,
    job: Option<Job>,
    poll: Option<Instant>,
    error: Option<String>,
}
pub(in crate::app) enum ResultData {
    List(Vec<String>),
    Loaded(String, egui::ColorImage, Arc<[u8]>),
    Job(Box<Job>),
    Closed,
}
enum Op {
    List,
    Load(String),
    Upload,
    Poll(ferrosky_proto::Uuid),
    Cancel(ferrosky_proto::Uuid),
}
async fn execute(client: Client, op: Op, lang: Language) -> Result<ResultData, String> {
    let failure = || lang.t("atlas-pack-error").to_owned();
    let response = match op {
        Op::List => client.landscapes().await.map(ResultData::List),
        Op::Load(id) => {
            let data = client
                .landscape_sheet(&id)
                .await
                .map_err(|e| client_error_text(&e))?;
            return tokio::task::spawn_blocking(move || {
                let sheet = image::load_from_memory_with_format(&data, image::ImageFormat::Png)
                    .ok()?
                    .into_rgba8();
                if sheet.dimensions() != (1024, 768) {
                    return None;
                }
                let mut config = ferrosky_hips::Config::new("local", "local", 0);
                config.tile_width = 256;
                let survey = config.validate().ok()?;
                let mut pixels = Vec::with_capacity(1024 * 512 * 4);
                let mut mask = Vec::with_capacity(1024 * 512);
                for y in 0..512 {
                    for x in 0..1024 {
                        let mut p = ferrosky_atlas::j2000(
                            -(f64::from(x) + 0.5) * 360. / 1024.,
                            90. - (f64::from(y) + 0.5) * 180. / 512.,
                        );
                        p.frame = ferrosky_atlas::EquatorialFrame::Icrs;
                        let cell = survey.locate(p, 0).ok()?;
                        let i = u32::try_from(cell.tile.index()).ok()?;
                        let pixel = sheet.get_pixel(
                            i % 4 * 256 + u32::from(cell.column),
                            i / 4 * 256 + u32::from(cell.row),
                        );
                        pixels.extend(pixel.0);
                        mask.push(pixel[3]);
                    }
                }
                Some(ResultData::Loaded(
                    id,
                    egui::ColorImage::from_rgba_unmultiplied([1024, 512], &pixels),
                    mask.into(),
                ))
            })
            .await
            .ok()
            .flatten()
            .ok_or_else(failure);
        }
        Op::Upload => {
            let bytes = tokio::task::spawn_blocking(|| -> std::io::Result<_> {
                use std::io::Read;
                let Some(path) = rfd::FileDialog::new()
                    .add_filter("PNG", &["png"])
                    .pick_file()
                else {
                    return Ok(None);
                };
                let mut bytes = Vec::new();
                std::fs::File::open(path)?
                    .take(8 * 1024 * 1024 + 1)
                    .read_to_end(&mut bytes)?;
                Ok(Some(bytes))
            })
            .await
            .map_err(|_| failure())?
            .map_err(|_| failure())?;
            let Some(bytes) = bytes else {
                return Ok(ResultData::Closed);
            };
            if bytes.len() > 8 * 1024 * 1024 {
                return Err(failure());
            }
            client
                .install_landscape(bytes.into())
                .await
                .map(|j| ResultData::Job(Box::new(j)))
        }
        Op::Poll(id) => client.job(id).await.map(|j| ResultData::Job(Box::new(j))),
        Op::Cancel(id) => client
            .cancel_job(id)
            .await
            .map(|j| ResultData::Job(Box::new(j))),
    };
    response.map_err(|e| client_error_text(&e))
}
impl Packs {
    pub(super) fn draw(
        &self,
        c: &ferrosky_atlas::render::Canvas<'_>,
        sky: Option<&ferrosky_atlas::landscape::Horizon>,
        night: bool,
    ) {
        if let (Some(t), Some(h)) = (&self.texture, sky) {
            let tint = ferrosky_atlas::render::texture_tint(night);
            ferrosky_atlas::milky_way::panorama(c, t, tint, |point| {
                let [az, alt] = h.horizontal(point);
                [h.panorama_x(az), 0.5 - alt / 180.]
            });
        }
    }
    fn controls(&mut self, ui: &mut egui::Ui, lang: Language) -> Option<Op> {
        let mut op = None;
        if let Some(ids) = self.ids.as_ref().filter(|ids| !ids.is_empty()) {
            let mut chosen = self.selected.clone().filter(|_| !self.plain);
            let options: Vec<(Option<String>, &str)> =
                std::iter::once((None, lang.t("atlas-pack-none")))
                    .chain(ids.iter().map(|id| {
                        let name = match id.as_str() {
                            "custom" => lang.t("atlas-pack-custom"),
                            "touchnstars" => lang.t("atlas-pack-meadow"),
                            other => other,
                        };
                        (Some(id.clone()), name)
                    }))
                    .collect();
            let before = chosen.clone();
            ui.add_enabled_ui(!self.pending, |ui| {
                Field::new(lang.t("atlas-pack")).choice(ui, &mut chosen, &options);
            });
            if chosen != before {
                self.plain = chosen.is_none();
                if let Some(id) = chosen {
                    op = Some(Op::Load(id));
                } else {
                    self.texture = None;
                    self.selected = None;
                    self.mask = None;
                }
            }
        }
        if let Some(job) = &self.job {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{:.0} %",
                    job.progress.fraction.unwrap_or_default() * 100.
                ));
                if ui
                    .add_enabled(!self.pending, Button::secondary(lang.t("hips-cancel")))
                    .clicked()
                {
                    op = Some(Op::Cancel(job.id));
                }
            });
        }
        ui.collapsing(lang.t("atlas-pack-own"), |ui| {
            ui.label(lang.t("atlas-pack-help"));
            if ui
                .add_enabled(
                    !self.pending && self.job.is_none(),
                    Button::secondary(lang.t("atlas-pack-upload")),
                )
                .clicked()
            {
                op = Some(Op::Upload);
            }
            if self.selected.is_some() {
                Field::new(lang.t("atlas-offset")).number(
                    ui,
                    &mut self.offset,
                    -180.0..=180.0,
                    Some("°"),
                );
            }
        });
        if self.pending {
            ui.spinner();
        }
        if let Some(e) = &self.error {
            super::status_text(ui, super::Severity::Danger, e);
        }
        op
    }
}

impl App {
    pub(super) fn pack_reply(&mut self, ctx: &egui::Context, result: Result<ResultData, String>) {
        let packs = &mut self.atlas.packs;
        packs.pending = false;
        packs.error = None;
        match result {
            Ok(ResultData::List(ids)) => {
                // The user's own panorama first, else the one that comes with Ferrosky.
                let wanted = ids
                    .iter()
                    .find(|id| *id == "custom")
                    .or_else(|| ids.first());
                let load = wanted
                    .filter(|_| packs.selected.is_none() && !packs.plain)
                    .cloned();
                packs.ids = Some(ids);
                if let Some(id) = load {
                    self.pack_start(ctx, Op::Load(id));
                }
            }
            Ok(ResultData::Loaded(id, image, mask)) => {
                packs.texture =
                    Some(ctx.load_texture("Landscape", image, egui::TextureOptions::LINEAR_REPEAT));
                packs.mask = Some(mask);
                packs.selected = Some(id);
            }
            Ok(ResultData::Job(job)) => {
                packs.job = None;
                match job.state {
                    JobState::Succeeded => {
                        let ids = packs.ids.get_or_insert_default();
                        if !ids.iter().any(|id| id == "custom") {
                            ids.push("custom".into());
                        }
                        self.pack_start(ctx, Op::Load("custom".into()));
                    }
                    JobState::Cancelled => {}
                    JobState::Failed => {
                        packs.error =
                            Some(self.interface.language.t("atlas-pack-error").to_owned());
                    }
                    _ => {
                        packs.job = Some(*job);
                        packs.poll = Some(Instant::now() + Duration::from_millis(300));
                    }
                }
            }
            Ok(ResultData::Closed) => {}
            Err(e) => {
                packs.error = Some(e);
                packs.job = None;
            }
        }
    }
    fn pack_start(&mut self, ctx: &egui::Context, op: Op) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let id = self.atlas.session;
        self.atlas.packs.pending = true;
        let lang = self.interface.language;
        self.dispatch(ctx, async move {
            Update::Atlas(Box::new(Reply::Pack(id, execute(client, op, lang).await)))
        });
    }
    /// The landscape part of the layers panel.
    pub(super) fn atlas_landscapes(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        lang: Language,
    ) {
        if self.client.is_some()
            && let Some(op) = self.atlas.packs.controls(ui, lang)
        {
            self.pack_start(ctx, op);
        }
    }

    /// Load the landscape on the first visit, follow an upload and keep the horizon in step.
    pub(super) fn atlas_packs(&mut self, ctx: &egui::Context) {
        let packs = &mut self.atlas.packs;
        if packs.ids.is_none()
            && !packs.pending
            && packs.error.is_none()
            && packs.job.is_none()
            && self.atlas.observer == Observer::Settled
            && self.client.is_some()
        {
            self.pack_start(ctx, Op::List);
            return;
        }
        if let Some(h) = &mut self.atlas.sky.horizon {
            h.set_offset(packs.offset);
            h.set_mask(packs.mask.clone());
        }
        if !packs.pending
            && let Some(job) = &packs.job
            && let Some(at) = packs.poll
        {
            if Instant::now() >= at {
                let id = job.id;
                self.pack_start(ctx, Op::Poll(id));
            } else {
                ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
            }
        }
    }
}
