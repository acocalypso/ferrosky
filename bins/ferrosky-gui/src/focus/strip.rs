// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The step strip of the Focus view and the preview textures behind it.

use crate::i18n::tr;
use crate::theme::{self, components::ThumbnailTile};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_autofocus::run::{FocusStep, StepStar};
use ferrosky_proto::Uuid;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Runs whose previews the daemon keeps, and so the GUI.
const KEPT_RUNS: usize = 2;
/// Pause before a failed preview is asked for again.
const RETRY: Duration = Duration::from_secs(5);
/// Previews fetched at the same time.
pub(super) const IN_FLIGHT: usize = 2;

/// What is known about the preview of one step.
pub(super) enum Preview {
    /// The request is out.
    Loading,
    /// The picture is decoded and waits for the next frame to become a texture.
    Decoded(egui::ColorImage),
    /// The texture, tinted by the theme when drawn.
    Ready(egui::TextureHandle),
    /// The daemon no longer has it, or it never made one.
    Expired,
    /// The request failed at this time; it is sent again a little later.
    Failed(Instant),
}

/// Preview textures and star lists of the last two runs.
#[derive(Default)]
pub(super) struct Previews {
    images: HashMap<(Uuid, u16), Preview>,
    stars: HashMap<(Uuid, u16), Option<Vec<StepStar>>>,
}

impl Previews {
    /// Forget everything about runs older than the two newest known ones. Run ids are
    /// time-ordered, so the smallest ones are the oldest.
    pub(super) fn keep_newest(&mut self, run: Uuid) {
        let mut runs: Vec<Uuid> = self
            .images
            .keys()
            .map(|(id, _)| *id)
            .chain(self.stars.keys().map(|(id, _)| *id))
            .chain(std::iter::once(run))
            .collect();
        runs.sort_unstable();
        runs.dedup();
        if runs.len() > KEPT_RUNS {
            let keep = &runs[runs.len() - KEPT_RUNS..];
            self.images.retain(|(id, _), _| keep.contains(id));
            self.stars.retain(|(id, _), _| keep.contains(id));
        }
    }

    /// Drop every texture and star list, for a new egui context.
    #[cfg(test)]
    pub(super) fn clear(&mut self) {
        self.images.clear();
        self.stars.clear();
    }

    pub(super) fn state(&self, run: Uuid, index: u16) -> Option<&Preview> {
        self.images.get(&(run, index))
    }

    pub(super) fn in_flight(&self) -> usize {
        self.images
            .values()
            .filter(|preview| matches!(preview, Preview::Loading))
            .count()
    }

    pub(super) fn mark_loading(&mut self, run: Uuid, index: u16) {
        self.images.insert((run, index), Preview::Loading);
    }

    pub(super) fn set(&mut self, run: Uuid, index: u16, preview: Preview) {
        self.images.insert((run, index), preview);
    }

    pub(super) fn stars(&self, run: Uuid, index: u16) -> Option<&Option<Vec<StepStar>>> {
        self.stars.get(&(run, index))
    }

    pub(super) fn mark_stars_loading(&mut self, run: Uuid, index: u16) {
        self.stars.insert((run, index), None);
    }

    pub(super) fn set_stars(&mut self, run: Uuid, index: u16, stars: Vec<StepStar>) {
        self.stars.insert((run, index), Some(stars));
    }

    /// Turn a decoded picture into a texture and return the texture, once there is one.
    pub(super) fn texture(
        &mut self,
        ctx: &egui::Context,
        run: Uuid,
        index: u16,
    ) -> Option<&egui::TextureHandle> {
        let slot = self.images.get_mut(&(run, index))?;
        if let Preview::Decoded(image) = slot {
            let image = std::mem::take(image);
            *slot = Preview::Ready(ctx.load_texture(
                format!("focus-step-{run}-{index}"),
                image,
                egui::TextureOptions::LINEAR,
            ));
        }
        match slot {
            Preview::Ready(texture) => Some(texture),
            _ => None,
        }
    }

    /// Whether a request for this step's preview is still worth sending.
    pub(super) fn wants(&self, run: Uuid, step: &FocusStep) -> bool {
        step.preview.is_some()
            && match self.images.get(&(run, step.index)) {
                None => true,
                Some(Preview::Failed(at)) => at.elapsed() >= RETRY,
                Some(_) => false,
            }
    }
}

/// What the user did in the strip this frame.
#[derive(Default)]
pub(super) struct StripOutput {
    /// A tile was pressed.
    pub(super) clicked: Option<u16>,
    /// The pointer is over a tile.
    pub(super) hovered: Option<u16>,
    /// A tile has keyboard focus.
    pub(super) focused: Option<u16>,
    /// Steps whose tiles are on screen and still need their preview.
    pub(super) wanted: Vec<u16>,
}

/// What the strip needs to draw.
pub(super) struct Strip<'a> {
    pub(super) language: Language,
    pub(super) run: Option<Uuid>,
    pub(super) steps: &'a [FocusStep],
    pub(super) selected: Option<u16>,
    pub(super) highlighted: Option<u16>,
    /// One scrolling row instead of wrapped rows.
    pub(super) scrolling: bool,
    /// Bring the selected tile into view this frame.
    pub(super) reveal: bool,
}

impl Strip<'_> {
    /// Draw one tile per step, sorted by focuser position.
    pub(super) fn show(
        self,
        ui: &mut egui::Ui,
        previews: &mut Previews,
        metric_is_hfr: bool,
    ) -> StripOutput {
        let mut sorted: Vec<&FocusStep> = self.steps.iter().collect();
        sorted.sort_by_key(|step| step.position);
        let mut output = StripOutput::default();
        let mut tiles = |ui: &mut egui::Ui| {
            for step in &sorted {
                self.tile(ui, previews, metric_is_hfr, step, &mut output);
            }
        };
        if self.scrolling {
            egui::ScrollArea::horizontal()
                .id_salt("focus-strip")
                .show(ui, |ui| {
                    ui.horizontal_top(&mut tiles);
                });
        } else {
            ui.horizontal_wrapped(&mut tiles);
        }
        output
    }

    fn tile(
        &self,
        ui: &mut egui::Ui,
        previews: &mut Previews,
        metric_is_hfr: bool,
        step: &FocusStep,
        output: &mut StripOutput,
    ) {
        let l = self.language;
        let number = u32::from(step.index) + 1;
        let no_stars = metric_is_hfr && step.star_count == Some(0);
        let (value_line, name) = match (step.hfr_px, no_stars) {
            (_, true) => (
                l.t("focus-tile-no-stars").to_owned(),
                tr!(
                    l,
                    "focus-tile-name-no-stars",
                    number = number,
                    position = step.position
                ),
            ),
            (Some(hfr), false) => (
                tr!(l, "focus-tile-hfr", value = l.decimal(hfr, 2)),
                tr!(
                    l,
                    "focus-tile-name",
                    number = number,
                    position = step.position,
                    value = l.decimal(hfr, 2)
                ),
            ),
            (None, false) => (
                tr!(l, "focus-tile-value", value = l.decimal(step.value, 4)),
                tr!(
                    l,
                    "focus-tile-name-value",
                    number = number,
                    position = step.position,
                    value = l.decimal(step.value, 4)
                ),
            ),
        };
        let title = tr!(
            l,
            "focus-tile-title",
            number = number,
            position = step.position
        );
        // A step with a preview that was not asked for yet or is on its way is loading; a
        // decoded one turns into a texture below.
        let loading = step.preview.is_some()
            && self.run.is_some_and(|run| {
                matches!(
                    previews.state(run, step.index),
                    None | Some(Preview::Loading | Preview::Failed(_))
                )
            });
        let texture = self
            .run
            .and_then(|run| previews.texture(ui.ctx(), run, step.index));
        let captions = [title.as_str(), value_line.as_str()];
        let selected = self.selected == Some(step.index);
        let tile = ThumbnailTile::new(&captions, &name)
            .texture(texture)
            .loading(loading)
            .selected(selected || self.highlighted == Some(step.index))
            .failed(no_stars)
            .stacked(true);
        let response = tile.show(ui);
        if response.clicked() {
            output.clicked = Some(step.index);
        }
        if response.hovered() {
            output.hovered = Some(step.index);
        }
        if response.has_focus() {
            output.focused = Some(step.index);
        }
        if self.reveal && selected {
            response.scroll_to_me(None);
        }
        if let Some(run) = self.run
            && ui.is_rect_visible(response.rect)
            && previews.wants(run, step)
        {
            output.wanted.push(step.index);
        }
    }
}

/// The note under the strip when previews are gone.
pub(super) fn expired_note(ui: &mut egui::Ui, language: Language) {
    let color = theme::tokens(ui.ctx()).color.ink_muted;
    ui.colored_label(color, language.t("focus-previews-kept"));
}
