// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::Request;
use crate::i18n::tr;
use crate::plot_series::{SeriesStyle, add_series};
use crate::theme::components::{Severity, status_text};
use crate::theme::{
    Theme,
    components::{Button, Card, Readout},
};
use crate::ui_preferences::Language;
use eframe::egui;
use egui_plot::{Legend, Plot};
use ferrosky_client::Client;
use ferrosky_proto::{
    GuideFrameDto, GuideStepDto, GuideStepsDto, PreviewQuery, StarSelectRequest, StepsQuery, Uuid,
};
use std::{collections::VecDeque, time::Duration};

const HISTORY: u32 = 96;
pub(crate) const POLL: Duration = Duration::from_secs(2);

/// Visible guide telemetry, held independently of the equipment snapshot.
#[derive(Default)]
pub(crate) struct Telemetry {
    pending: bool,
    next: Option<std::time::Instant>,
    cursor: u64,
    steps: VecDeque<GuideStepDto>,
    error: Option<String>,
    frame: Option<RenderedFrame>,
    image_error: Option<String>,
}

struct GuideImage {
    id: Uuid,
    pixels: egui::ColorImage,
    metadata: GuideFrameDto,
}

struct RenderedFrame {
    id: Uuid,
    texture: egui::TextureHandle,
    metadata: GuideFrameDto,
}

/// Incremental fetch of steps and a bounded guide image.
pub(crate) struct Fetch {
    after: u64,
    last_image: Option<Uuid>,
    frames: bool,
}

/// Result of one telemetry fetch. A missing frame is normal before the first exposure.
pub(crate) struct Update {
    steps: Result<GuideStepsDto, String>,
    frame: Result<FrameUpdate, String>,
}

enum FrameUpdate {
    Unchanged,
    Clear,
    New(Box<GuideImage>),
}

impl Fetch {
    pub(crate) async fn execute(self, client: &Client) -> Update {
        let query = StepsQuery {
            after: Some(self.after),
            limit: Some(HISTORY),
        };
        let (steps, frame) = tokio::join!(client.guider_steps(&query), async {
            if self.frames {
                self.guide_image(client).await
            } else {
                Ok(FrameUpdate::Clear)
            }
        });
        Update {
            steps: steps.map_err(|error| crate::i18n::client_error_text(&error)),
            frame,
        }
    }

    async fn guide_image(&self, client: &Client) -> Result<FrameUpdate, String> {
        let metadata = match client.guider_frame().await {
            Ok(frame) => frame,
            Err(error) if error.code() == Some(ferrosky_proto::ProblemCode::ImageNotFound) => {
                return Ok(FrameUpdate::Clear);
            }
            Err(error) => return Err(crate::i18n::client_error_text(&error)),
        };
        let Some(id) = metadata.image_id else {
            return Ok(FrameUpdate::Clear);
        };
        if metadata.width == 0 || metadata.height == 0 {
            return Err("Invalid guide frame dimensions.".into());
        }
        if Some(id) == self.last_image {
            return Ok(FrameUpdate::Unchanged);
        }
        let bytes = client
            .preview(
                id,
                &PreviewQuery {
                    width: Some(512),
                    format: Some("png".into()),
                    ..PreviewQuery::default()
                },
            )
            .await
            .map_err(|error| crate::i18n::client_error_text(&error))?;
        let pixels = tokio::task::spawn_blocking(move || {
            let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                .ok()?
                .into_luma8();
            let size = [
                usize::try_from(image.width()).ok()?,
                usize::try_from(image.height()).ok()?,
            ];
            Some(egui::ColorImage::from_gray(size, image.as_raw()))
        })
        .await
        .map_err(|error| error.to_string())?
        .ok_or("Invalid guide preview.")?;
        Ok(FrameUpdate::New(Box::new(GuideImage {
            id,
            pixels,
            metadata,
        })))
    }
}

impl Telemetry {
    pub(crate) fn due(&mut self, frames: bool, newest: u64) -> Option<Fetch> {
        let now = std::time::Instant::now();
        if self.pending || self.next.is_some_and(|next| next > now) {
            return None;
        }
        self.pending = true;
        self.next = Some(now + POLL);
        // Returning after a long absence should fetch only the visible window.
        let after = self.cursor.max(newest.saturating_sub(u64::from(HISTORY)));
        if after > self.cursor {
            self.steps.clear();
        }
        Some(Fetch {
            after,
            last_image: self.frame.as_ref().map(|frame| frame.id),
            frames,
        })
    }

    pub(crate) fn apply(&mut self, ctx: &egui::Context, update: Update) {
        self.pending = false;
        match update.steps {
            Ok(batch) => {
                self.error = None;
                self.append(batch);
            }
            Err(error) => self.error = Some(error),
        }
        self.image_error = None;
        self.frame = match update.frame {
            Ok(FrameUpdate::Unchanged) => return,
            Ok(FrameUpdate::Clear) => None,
            Err(message) => {
                self.image_error = Some(message);
                None
            }
            Ok(FrameUpdate::New(frame)) => Some(RenderedFrame {
                id: frame.id,
                texture: ctx.load_texture(
                    "guide-camera",
                    frame.pixels,
                    egui::TextureOptions::LINEAR,
                ),
                metadata: frame.metadata,
            }),
        };
    }

    fn append(&mut self, batch: GuideStepsDto) {
        if batch.gap {
            self.steps.clear();
        }
        for step in batch.steps {
            if self.steps.back().is_some_and(|previous| {
                step.frame < previous.frame || step.elapsed_s < previous.elapsed_s
            }) {
                self.steps.clear();
            }
            if self.steps.len() == HISTORY as usize {
                self.steps.pop_front();
            }
            self.steps.push_back(step);
        }
        self.cursor = batch.last_seq;
    }

    #[cfg(test)]
    pub(crate) fn sample_count(&self) -> usize {
        self.steps.len()
    }

    #[cfg(test)]
    pub(crate) fn reload_image(&mut self) {
        self.frame = None;
        self.pending = false;
        self.next = None;
    }

    /// Live RA and Dec history with a shared unit for both axes.
    pub(super) fn chart(&self, ui: &mut egui::Ui, theme: Theme, language: Language) {
        let angular = self
            .steps
            .iter()
            .all(|step| step.ra_arcsec.is_some() && step.dec_arcsec.is_some());
        let unit = if angular { "arcsec" } else { "px" };
        let valid = self.steps.iter().filter(|step| step.error_code.is_none());
        let ra: Vec<_> = valid
            .clone()
            .map(|step| {
                [
                    step.elapsed_s,
                    if angular {
                        step.ra_arcsec.unwrap_or_default()
                    } else {
                        step.ra_distance_raw
                    },
                ]
            })
            .collect();
        let dec: Vec<_> = valid
            .map(|step| {
                [
                    step.elapsed_s,
                    if angular {
                        step.dec_arcsec.unwrap_or_default()
                    } else {
                        step.dec_distance_raw
                    },
                ]
            })
            .collect();
        Card::new()
            .title(language.t("guiding-guide-error"))
            .show(ui, |ui| {
                if let Some(error) = &self.error {
                    status_text(
                        ui,
                        Severity::Danger,
                        tr!(
                            language,
                            "guiding-steps-refresh-failed",
                            error = error.as_str()
                        ),
                    );
                }
                if ra.is_empty() {
                    ui.label(language.t("guiding-chart-fills-in-as-guider-measures-star"));
                    return;
                }
                let label = tr!(
                    language,
                    "guiding-chart-summary",
                    ra = language.decimal(ra.last().map_or(0.0, |point| point[1]), 2),
                    dec = language.decimal(dec.last().map_or(0.0, |point| point[1]), 2),
                    unit = unit,
                    samples = ra.len()
                );
                let sizes = crate::theme::tokens(ui.ctx()).size;
                let height = (crate::shell::work_area(ui.ctx()).height() / 3.0)
                    .clamp(sizes.thumb * 1.5, sizes.plot_height);
                Plot::new("live-guide-error")
                    .height(height)
                    .x_axis_label(language.t("guiding-time-s"))
                    .y_axis_label(unit)
                    .x_axis_formatter(move |mark, _| language.axis(mark))
                    .y_axis_formatter(move |mark, _| language.axis(mark))
                    .include_y(0.0)
                    .legend(Legend::default())
                    .allow_scroll(false)
                    .show(ui, |plot| {
                        add_series(plot, "RA", ra, SeriesStyle::new(theme, 0));
                        add_series(plot, "Dec", dec, SeriesStyle::new(theme, 1));
                    })
                    .response
                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &label));
            });
    }

    /// Guide camera field while selecting, or the tracked star crop.
    pub(super) fn star(
        &self,
        ui: &mut egui::Ui,
        theme: Theme,
        select: bool,
        language: Language,
    ) -> Option<Request> {
        Card::new()
            .title(language.t("guiding-guide-star"))
            .show(ui, |ui| {
                if let Some(frame) = &self.frame {
                    frame.show(ui, theme, select, language)
                } else if let Some(error) = &self.image_error {
                    status_text(
                        ui,
                        Severity::Warning,
                        tr!(
                            language,
                            "guiding-preview-unavailable",
                            error = error.as_str()
                        ),
                    );
                    None
                } else {
                    ui.label(language.t("guiding-guide-camera-has-not-supplied-frame-yet"));
                    None
                }
            })
            .inner
    }
}

impl RenderedFrame {
    fn show(
        &self,
        ui: &mut egui::Ui,
        theme: Theme,
        select: bool,
        language: Language,
    ) -> Option<Request> {
        let frame = &self.metadata;
        let primary = frame.stars.iter().find(|star| star.is_primary);
        let size = egui::vec2(frame.width as f32, frame.height as f32);
        let crop = if select {
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0))
        } else if let Some((x, y)) = primary
            .map(|star| (star.x, star.y))
            .or_else(|| frame.lock_position.as_ref().map(|point| (point.x, point.y)))
        {
            crop_uv(x as f32, y as f32, size)
        } else {
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0))
        };
        let extent = crop.size() * size;
        // Measure the stable workspace, not the unbounded parent scroll area.
        let sizes = crate::theme::tokens(ui.ctx()).size;
        let max_height = (crate::shell::work_area(ui.ctx()).height() * 0.45)
            .clamp(sizes.thumb * 2.0, sizes.plot_height * 1.5);
        let scale = (ui.available_width() / extent.x).min(max_height / extent.y);
        let response = ui.add(
            egui::Image::new((self.texture.id(), extent * scale))
                .uv(crop)
                .tint(theme.tokens().color.texture_tint())
                .sense(if select {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                }),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Image,
                true,
                if select {
                    language.t("guiding-guide-camera-frame")
                } else {
                    language.t("guiding-guide-star-crop")
                },
            )
        });
        if let Some(star) = primary {
            ui.vertical(|ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(Readout::new("SNR", &language.decimal(star.snr, 1)));
                    ui.add(Readout::new("HFD", &language.decimal(star.hfd, 2)).unit("px"));
                });
            });
        }
        if !select {
            return None;
        }
        if response.clicked()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let point = (pointer - response.rect.min) / response.rect.size() * size;
            return Some(Request::Select(StarSelectRequest {
                x: Some(f64::from(point.x)),
                y: Some(f64::from(point.y)),
            }));
        }
        let mut selected = None;
        ui.horizontal_wrapped(|ui| {
            for star in frame.stars.iter().take(6) {
                if ui
                    .add(Button::quiet(tr!(
                        language,
                        "guiding-star-at",
                        x = format!("{:.0}", star.x),
                        y = format!("{:.0}", star.y)
                    )))
                    .clicked()
                {
                    selected = Some(Request::Select(StarSelectRequest {
                        x: Some(star.x),
                        y: Some(star.y),
                    }));
                }
            }
        });
        selected
    }
}

fn crop_uv(x: f32, y: f32, size: egui::Vec2) -> egui::Rect {
    let extent = size.min(egui::Vec2::splat(72.0));
    let min = (egui::vec2(x, y) - extent * 0.5).clamp(egui::Vec2::ZERO, size - extent);
    egui::Rect::from_min_max((min / size).to_pos2(), ((min + extent) / size).to_pos2())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(frame: Result<FrameUpdate, String>) -> Update {
        Update {
            steps: Ok(GuideStepsDto {
                steps: vec![],
                last_seq: 0,
                gap: false,
            }),
            frame,
        }
    }

    fn image() -> FrameUpdate {
        let id = Uuid::new_v4();
        FrameUpdate::New(Box::new(GuideImage {
            id,
            pixels: egui::ColorImage::from_gray([1, 1], &[128]),
            metadata: serde_json::from_value(serde_json::json!({
                "imageId": id, "frame": 1, "at": "2026-12-11T22:36:00Z",
                "width": 1, "height": 1, "bitDepth": 8, "stars": []
            }))
            .unwrap(),
        }))
    }

    #[test]
    fn only_unchanged_previews_remain_selectable() {
        let ctx = egui::Context::default();
        let mut telemetry = Telemetry::default();
        telemetry.apply(&ctx, update(Ok(image())));
        let id = telemetry.frame.as_ref().unwrap().id;
        telemetry.apply(&ctx, update(Ok(FrameUpdate::Unchanged)));
        assert_eq!(telemetry.frame.as_ref().unwrap().id, id);
        telemetry.apply(&ctx, update(Err("offline".into())));
        assert!(telemetry.frame.is_none());
        assert_eq!(telemetry.image_error.as_deref(), Some("offline"));
        telemetry.apply(&ctx, update(Ok(image())));
        assert!(telemetry.image_error.is_none());
        telemetry.apply(&ctx, update(Ok(FrameUpdate::Clear)));
        assert!(telemetry.frame.is_none());
    }

    #[test]
    fn returning_to_guiding_skips_old_steps_without_overlapping_requests() {
        let mut telemetry = Telemetry {
            cursor: 15,
            ..Telemetry::default()
        };
        assert_eq!(
            telemetry.due(true, 10_000).unwrap().after,
            10_000 - u64::from(HISTORY)
        );
        assert!(telemetry.due(true, 10_001).is_none());
    }
}
