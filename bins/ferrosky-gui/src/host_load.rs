// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Load of the computer that runs Ferrosky: a short line in the top bar when the user wants it, a
//! warning when the disk for images runs full, and the room left on the page for saving images.

use crate::i18n::tr;
use crate::theme;
use crate::theme::components::{Banner, Card, Severity};
use crate::ui_preferences::Language;
use eframe::egui::{self, TextStyle};
use ferrosky_proto::platform::{ImageFolderSource, ImageStorageDto, SystemMetricsDto};
use std::time::{Duration, Instant};

/// Time between readings while somebody looks at them.
const LIVE: Duration = Duration::from_secs(3);
/// Time between readings for the disk warning alone.
const QUIET: Duration = Duration::from_secs(30);

const GIB: u64 = 1 << 30;
/// Below this much room the next images are at risk.
const CRITICAL: u64 = 5 * GIB;
/// Below this much room, and a tenth of the volume, the user should tidy up. The share keeps small
/// memory cards from warning for ever.
const LOW: u64 = 20 * GIB;
const LOW_SHARE: u64 = 10;
/// Saved frames hold 16 bits per pixel.
const BYTES_PER_PIXEL: u64 = 2;

/// How full the volume of the images is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Room {
    Low,
    Critical,
}

fn room(images: &ImageStorageDto) -> Option<Room> {
    let free = images.available_bytes;
    if free < CRITICAL {
        Some(Room::Critical)
    } else if free < LOW && free < images.total_bytes / LOW_SHARE {
        Some(Room::Low)
    } else {
        None
    }
}

/// The latest reading and when the next one is due.
#[derive(Default)]
pub(crate) struct HostLoad {
    metrics: Option<SystemMetricsDto>,
    loading: bool,
    read_at: Option<Instant>,
}

impl HostLoad {
    /// Forget everything (a new connection).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Whether to read now. `live` means the values are on the screen.
    pub(crate) fn due(&mut self, ctx: &egui::Context, live: bool) -> bool {
        if self.loading {
            return false;
        }
        let every = if live { LIVE } else { QUIET };
        let wait = self
            .read_at
            .map_or(Duration::ZERO, |at| every.saturating_sub(at.elapsed()));
        if wait.is_zero() {
            self.loading = true;
            return true;
        }
        ctx.request_repaint_after(wait);
        false
    }

    /// Take an answer. A failed reading shows nothing instead of old values.
    pub(crate) fn apply(&mut self, metrics: Option<SystemMetricsDto>) {
        self.loading = false;
        self.read_at = Some(Instant::now());
        self.metrics = metrics;
    }

    /// Room left for images when it is short, with the free bytes.
    pub(crate) fn short_of_room(&self) -> Option<(Room, u64)> {
        let images = self.metrics.as_ref()?.images.as_ref()?;
        room(images).map(|state| (state, images.available_bytes))
    }

    /// What the top bar shows.
    pub(crate) fn line(&self, language: Language) -> Option<Line> {
        let metrics = self.metrics.as_ref()?;
        let cpu = metrics.host_cpu_percent.map(|percent| {
            tr!(
                language,
                "shell-load-cpu",
                percent = language.decimal(f64::from(percent), 0)
            )
        });
        let memory = metrics
            .host_total_memory_bytes
            .zip(metrics.host_available_memory_bytes)
            .map(|(total, available)| {
                tr!(
                    language,
                    "shell-load-memory",
                    used = language.size(total.saturating_sub(available)),
                    total = language.size(total)
                )
            });
        let disk = metrics.images.as_ref().map(|images| {
            tr!(
                language,
                "shell-load-disk",
                free = language.size(images.available_bytes)
            )
        });
        let short = cpu.clone().or_else(|| memory.clone())?;
        let parts: Vec<_> = [cpu, memory, disk].into_iter().flatten().collect();
        let mut hint = vec![language.t("shell-load-hint").to_owned()];
        hint.extend(parts.iter().cloned());
        if let Some(images) = &metrics.images {
            hint.push(tr!(
                language,
                "shell-load-folder",
                folder = images.directory.as_str()
            ));
        }
        Some(Line {
            full: parts.join(", "),
            short,
            hint: hint.join("\n"),
        })
    }

    /// The card with the room left for images. `frame` is the size of one image in pixels.
    pub(crate) fn images_card(
        &self,
        ui: &mut egui::Ui,
        language: Language,
        frame: Option<(u32, u32)>,
    ) {
        let Some(images) = self
            .metrics
            .as_ref()
            .and_then(|metrics| metrics.images.as_ref())
        else {
            return;
        };
        Card::new()
            .fill_width()
            .title(language.t("shell-room-title"))
            .show(ui, |ui| {
                if let Some(missing) = &images.missing {
                    let text = tr!(
                        language,
                        "shell-room-missing",
                        wanted = missing.as_str(),
                        folder = images.directory.as_str()
                    );
                    Banner::new(Severity::Warning, &text).show(ui);
                }
                if images.source == ImageFolderSource::Drive {
                    ui.label(language.t("shell-room-drive"));
                }
                if let Some(state) = room(images) {
                    let (severity, text) = match state {
                        Room::Low => (Severity::Warning, "shell-room-low"),
                        Room::Critical => (Severity::Danger, "shell-room-critical"),
                    };
                    Banner::new(severity, language.t(text)).show(ui);
                }
                ui.label(tr!(
                    language,
                    "shell-room-free",
                    free = language.size(images.available_bytes),
                    total = language.size(images.total_bytes)
                ));
                if let Some(count) = frame.and_then(|frame| frames(images.available_bytes, frame)) {
                    ui.label(tr!(language, "shell-room-frames", count = count));
                }
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(tr!(
                            language,
                            "shell-load-folder",
                            folder = images.directory.as_str()
                        ))
                        .weak(),
                    )
                    .wrap(),
                );
            });
    }
}

/// How many uncompressed images fit, rounded down to two digits because it is an estimate.
fn frames(free: u64, (width, height): (u32, u32)) -> Option<u64> {
    let frame = u64::from(width) * u64::from(height) * BYTES_PER_PIXEL;
    let count = free.checked_div(frame)?;
    let step = 10u64.pow(count.checked_ilog10().unwrap_or(0).saturating_sub(1));
    Some(count / step * step)
}

/// The load in words, long and short.
pub(crate) struct Line {
    full: String,
    short: String,
    hint: String,
}

impl Line {
    /// Draw as much as fits, or nothing. The rest is in the tooltip.
    pub(crate) fn show(&self, ui: &mut egui::Ui) {
        let t = theme::tokens(ui.ctx());
        let font = TextStyle::Monospace.resolve(ui.style());
        let room = ui.available_width() - 2.0 * ui.spacing().item_spacing.x;
        for text in [&self.full, &self.short] {
            let galley = ui
                .painter()
                .layout_no_wrap(text.clone(), font.clone(), t.color.ink_muted);
            if galley.size().x <= room {
                ui.label(galley).on_hover_text(&self.hint);
                return;
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn example() -> SystemMetricsDto {
    SystemMetricsDto {
        host_cpu_percent: Some(23.4),
        host_total_memory_bytes: Some(8_000_000_000),
        host_available_memory_bytes: Some(4_900_000_000),
        images: Some(ImageStorageDto {
            directory: "/home/astro/ferrosky/images".into(),
            source: ImageFolderSource::Default,
            missing: None,
            total_bytes: 1_000_000_000_000,
            available_bytes: 412_000_000_000,
        }),
        ..SystemMetricsDto::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(total: u64, free: u64) -> ImageStorageDto {
        ImageStorageDto {
            directory: "images".into(),
            source: ImageFolderSource::Default,
            missing: None,
            total_bytes: total * GIB,
            available_bytes: free * GIB,
        }
    }

    #[test]
    fn a_full_disk_warns_and_a_small_card_does_not() {
        assert_eq!(room(&volume(500, 100)), None);
        assert_eq!(room(&volume(500, 19)), Some(Room::Low));
        assert_eq!(room(&volume(32, 19)), None);
        assert_eq!(room(&volume(32, 4)), Some(Room::Critical));
    }

    #[test]
    fn the_estimate_is_rounded_down() {
        assert_eq!(frames(412_000_000_000, (6248, 4176)), Some(7800));
        assert_eq!(frames(100, (6248, 4176)), Some(0));
        assert_eq!(frames(100, (0, 0)), None);
    }

    #[test]
    fn the_line_leaves_out_what_the_computer_does_not_report() {
        let mut load = HostLoad::default();
        assert!(load.line(Language::German).is_none());
        load.apply(Some(example()));
        let line = load.line(Language::German).expect("line");
        assert_eq!(line.full, "CPU 23 %, RAM 3,1 GB von 8,0 GB, frei 412 GB");
        assert_eq!(line.short, "CPU 23 %");
        load.apply(Some(SystemMetricsDto {
            host_cpu_percent: Some(5.0),
            ..SystemMetricsDto::default()
        }));
        assert_eq!(load.line(Language::English).expect("line").full, "CPU 5 %");
        load.apply(None);
        assert!(load.line(Language::English).is_none());
    }
}
