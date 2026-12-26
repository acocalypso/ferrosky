// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The picture and the values Tonight shows: the live stack or the last frame, and what is known
//! about the running sequence.

use super::parts;
use crate::i18n::tr;
use crate::platform::livestack::picture;
use crate::sequence::Progress;
use crate::shell::duration_text;
use crate::theme::components::{Button, Card, Readout, progress_thin};
use crate::theme::{self};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::{
    ImageListQuery, ImageSummary, PreviewQuery, Timestamp, Uuid,
    livestack::{LivestackPreviewQuery, LivestackSession, LivestackSessionState},
};
use std::time::{Duration, Instant};

/// Time between two readings while a sequence runs.
const RUNNING: Duration = Duration::from_secs(5);
/// Time between two readings otherwise.
const IDLE: Duration = Duration::from_secs(20);
/// Width of the requested previews in pixels.
const PREVIEW_WIDTH: u32 = 1600;

/// Which picture a texture shows, so that an unchanged one is not loaded again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Shown {
    Frame(Uuid),
    Stack(Uuid, u32),
}

pub(in crate::app) struct Reading {
    last: Option<ImageSummary>,
    stack: Option<LivestackSession>,
    flip_s: Option<f64>,
    picture: Option<(Shown, Result<egui::ColorImage, String>)>,
}

#[derive(Default)]
pub(super) struct Session {
    pending: bool,
    next: Option<Instant>,
    /// A reading succeeded.
    known: bool,
    last: Option<ImageSummary>,
    stack: Option<LivestackSession>,
    flip_s: Option<f64>,
    texture: Option<(Shown, egui::TextureHandle)>,
    error: Option<String>,
    /// The user wants the single frame although a live stack runs.
    single: bool,
}

/// What a reading should load.
pub(super) struct Plan {
    stack: bool,
    single: bool,
    mount: bool,
    have: Option<Shown>,
}

pub(super) async fn read(client: Client, plan: Plan) -> Reading {
    let query = ImageListQuery {
        limit: Some(1),
        ..ImageListQuery::default()
    };
    let (images, stacks, mount) = tokio::join!(
        client.images(&query),
        async {
            if plan.stack {
                client.livestack_sessions().await.ok()
            } else {
                None
            }
        },
        async {
            if plan.mount {
                client.mount_state().await.ok()
            } else {
                None
            }
        }
    );
    let last = images.ok().and_then(|page| page.items.into_iter().next());
    let stack = stacks.and_then(|list| {
        list.items
            .into_iter()
            .find(|session| session.state == LivestackSessionState::Running && session.frames > 0)
    });
    let wanted = match (&stack, &last) {
        (Some(session), _) if !plan.single => Some(Shown::Stack(session.id, session.frames)),
        (_, Some(image)) => Some(Shown::Frame(image.id)),
        _ => None,
    };
    let picture = match wanted.filter(|wanted| plan.have != Some(*wanted)) {
        None => None,
        Some(shown) => {
            let bytes = match shown {
                Shown::Stack(id, _) => {
                    let query = LivestackPreviewQuery {
                        width: Some(PREVIEW_WIDTH),
                        ..LivestackPreviewQuery::default()
                    };
                    client.livestack_preview(id, &query).await
                }
                Shown::Frame(id) => {
                    let query = PreviewQuery {
                        width: Some(PREVIEW_WIDTH),
                        stretch: Some("auto".to_owned()),
                        ..PreviewQuery::default()
                    };
                    // A frame that left the memory still has its thumbnail.
                    match client.preview(id, &query).await {
                        Ok(bytes) => Ok(bytes),
                        Err(_) => client.image_thumbnail(id).await,
                    }
                }
            };
            Some((
                shown,
                match bytes {
                    Ok(bytes) => picture(bytes).await,
                    Err(error) => Err(crate::i18n::client_error_text(&error)),
                },
            ))
        }
    };
    Reading {
        last,
        stack,
        flip_s: mount
            .and_then(|state| state.status)
            .and_then(|status| status.time_to_flip_s),
        picture,
    }
}

impl Session {
    pub(super) fn due(&mut self, running: bool, stack: bool, mount: bool) -> Option<Plan> {
        let now = Instant::now();
        let limit = now + if running { RUNNING } else { IDLE };
        // A longer wait from the idle time does not hold back a sequence that just started.
        if self.pending || self.next.is_some_and(|next| now < next && next <= limit) {
            return None;
        }
        self.pending = true;
        self.next = Some(limit);
        Some(Plan {
            stack,
            single: self.single,
            mount,
            have: self.texture.as_ref().map(|(shown, _)| *shown),
        })
    }

    /// Load again now (a new frame was reported).
    pub(super) fn poke(&mut self) {
        self.next = None;
    }

    pub(super) fn apply(&mut self, ctx: &egui::Context, reading: Reading) {
        self.pending = false;
        self.known = true;
        self.last = reading.last;
        self.stack = reading.stack;
        self.flip_s = reading.flip_s;
        match reading.picture {
            None => {}
            Some((shown, Ok(mut image))) => {
                if self
                    .last
                    .as_ref()
                    .is_some_and(|last| last.view_rotated && shown == Shown::Frame(last.id))
                {
                    // Backwards is half a turn.
                    image.pixels_mut().reverse();
                }
                self.error = None;
                self.texture = Some((
                    shown,
                    ctx.load_texture("tonight-picture", image, egui::TextureOptions::LINEAR),
                ));
            }
            Some((_, Err(error))) => {
                self.error = Some(error);
                self.texture = None;
            }
        }
    }

    /// Whether at least one frame exists; `None` until the daemon answered.
    pub(super) fn has_frame(&self) -> Option<bool> {
        self.known.then_some(self.last.is_some())
    }

    /// The large picture over the given height.
    pub(super) fn picture(&mut self, ui: &mut egui::Ui, height: f32, language: Language) {
        let t = theme::tokens(ui.ctx());
        Card::new().fill_width().show(ui, |ui| {
            let top = ui.cursor().top();
            ui.horizontal_wrapped(|ui| {
                if self.stack.is_some() {
                    for (single, id) in [
                        (false, "tonight-live-stack"),
                        (true, "tonight-single-frame"),
                    ] {
                        let label = language.t(id);
                        if theme::tab(ui, t.theme, self.single == single, label).clicked() {
                            self.single = single;
                            self.poke();
                        }
                    }
                }
                parts::muted(ui, &self.caption(language));
            });
            let used = ui.cursor().top() - top;
            let size = egui::vec2(
                ui.available_width(),
                (height - used - 2.0 * t.size.card_padding - t.space.stack)
                    .max(t.size.live_min_width / 2.0),
            );
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, t.shape.radius_control, t.color.ground);
            if let Some((_, texture)) = &self.texture {
                let picture = texture.resolution_vec2();
                let scale = (rect.width() / picture.x).min(rect.height() / picture.y);
                let place = egui::Rect::from_center_size(rect.center(), picture * scale);
                egui::Image::new((texture.id(), place.size()))
                    .tint(t.color.texture_tint())
                    .paint_at(ui, place);
                let name = language.t("tonight-picture");
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
            } else {
                let text = match &self.error {
                    Some(error) => error.as_str(),
                    None if self.known => language.t("tonight-no-picture"),
                    None => language.t("tonight-loading"),
                };
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    text,
                    egui::TextStyle::Body.resolve(ui.style()),
                    t.color.ink_muted,
                );
            }
        });
    }

    fn caption(&self, language: Language) -> String {
        if let (Some(stack), false) = (&self.stack, self.single) {
            return tr!(language, "tonight-stacked-frames", count = stack.frames);
        }
        let Some(image) = &self.last else {
            return language.t("tonight-last-frame").to_owned();
        };
        let mut words: Vec<String> = Vec::new();
        words.extend(image.target_name.clone().filter(|name| !name.is_empty()));
        words.extend(image.filter.clone().filter(|name| !name.is_empty()));
        words.push(parts::exposure(image.exposure_s, language));
        words.push(parts::clock(image.captured_at));
        words.join(", ")
    }

    /// The cards beside the picture while a sequence runs.
    pub(super) fn cards(
        &self,
        ui: &mut egui::Ui,
        progress: Option<&Progress>,
        guiding_arcsec: Option<f64>,
        language: Language,
    ) {
        now_card(ui, progress, language);
        if let Some(progress) = progress.filter(|progress| !progress.rows.is_empty()) {
            rows_card(ui, progress, language);
        }
        self.quality(ui, guiding_arcsec, language);
        if let Some(flip) = self
            .flip_s
            .filter(|seconds| progress.is_some_and(|p| p.flips) && *seconds > 0.0)
        {
            Card::new()
                .fill_width()
                .title(language.t("tonight-next-event"))
                .show(ui, |ui| {
                    ui.label(tr!(
                        language,
                        "tonight-meridian-flip-in",
                        time = duration_text(flip)
                    ));
                });
        }
    }

    fn quality(&self, ui: &mut egui::Ui, guiding_arcsec: Option<f64>, language: Language) {
        let hfr = self.last.as_ref().and_then(|image| image.hfr_px);
        let sensor = self
            .last
            .as_ref()
            .and_then(|image| image.sensor_temperature_c);
        if hfr.is_none() && sensor.is_none() && guiding_arcsec.is_none() {
            return;
        }
        Card::new()
            .fill_width()
            .title(language.t("tonight-quality"))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::tokens(ui.ctx()).space.region;
                    if let Some(hfr) = hfr {
                        ui.add(
                            Readout::new(
                                language.t("tonight-star-size"),
                                &language.decimal(hfr, 2),
                            )
                            .unit("px"),
                        );
                    }
                    if let Some(rms) = guiding_arcsec {
                        ui.add(
                            Readout::new(language.t("tonight-guiding"), &language.decimal(rms, 2))
                                .unit("\""),
                        );
                    }
                    if let Some(sensor) = sensor {
                        ui.add(
                            Readout::new(
                                language.t("tonight-sensor"),
                                &language.decimal(sensor, 1),
                            )
                            .unit("\u{b0}C"),
                        );
                    }
                });
            });
    }

    /// The last frame's page.
    pub(super) fn capture_button(ui: &mut egui::Ui, language: Language) -> bool {
        ui.add(Button::secondary(language.t("tonight-to-camera")))
            .clicked()
    }
}

fn now_card(ui: &mut egui::Ui, progress: Option<&Progress>, language: Language) {
    Card::new()
        .fill_width()
        .title(language.t("tonight-now"))
        .show(ui, |ui| {
            let Some(progress) = progress else {
                parts::muted(ui, language.t("tonight-loading"));
                return;
            };
            if let Some(exposure) = &progress.exposure {
                parts::headline(
                    ui,
                    &tr!(
                        language,
                        "tonight-exposure-of",
                        frame = exposure.frame,
                        count = exposure.count
                    ),
                );
                let mut words = Vec::new();
                if let Some(filter) = &exposure.filter {
                    words.push(tr!(language, "tonight-filter", filter = filter.as_str()));
                }
                words.push(parts::exposure(exposure.seconds, language));
                words.push(tr!(
                    language,
                    "tonight-left",
                    time = duration_text(exposure.left_s)
                ));
                parts::muted(ui, &words.join(", "));
                progress_thin(ui, exposure.fraction, None);
            } else {
                parts::headline(
                    ui,
                    progress
                        .step
                        .as_deref()
                        .unwrap_or_else(|| language.t("tonight-step-unknown")),
                );
            }
            if let Some(next) = &progress.next {
                parts::pair(ui, language.t("tonight-after"), next);
            }
            if let Some(end) = progress.left_s.and_then(end_time) {
                // Focusing, dithering and downloads come on top of the exposure time.
                parts::pair(ui, language.t("tonight-done-at"), &parts::clock(end));
            }
        });
}

fn end_time(seconds: f64) -> Option<Timestamp> {
    let span = jiff::SignedDuration::try_from_secs_f64(seconds).ok()?;
    jiff::Timestamp::now().checked_add(span).ok().map(Timestamp)
}

fn rows_card(ui: &mut egui::Ui, progress: &Progress, language: Language) {
    Card::new()
        .fill_width()
        .title(language.t("tonight-progress"))
        .show(ui, |ui| {
            let t = theme::tokens(ui.ctx());
            for row in &progress.rows {
                ui.horizontal(|ui| {
                    let name = row
                        .filter
                        .clone()
                        .unwrap_or_else(|| parts::exposure(row.exposure_s, language));
                    let size = egui::vec2(t.size.control_height, ui.spacing().interact_size.y);
                    ui.allocate_ui_with_layout(
                        size,
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(size.x);
                            ui.add(egui::Label::new(&name).truncate())
                                .on_hover_text(&name);
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(format!("{}/{}", row.done, row.planned));
                        #[allow(clippy::cast_precision_loss)]
                        let fraction = row.done as f32 / row.planned.max(1) as f32;
                        let width = ui.available_width();
                        progress_thin(ui, fraction, Some(width));
                    });
                });
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_started_sequence_is_read_before_the_idle_time_ends() {
        let mut session = Session::default();
        assert!(session.due(false, false, false).is_some());
        assert!(session.due(false, false, false).is_none(), "still pending");
        session.pending = false;
        assert!(session.due(false, false, false).is_none());
        assert!(session.due(true, false, false).is_some());
    }
}
