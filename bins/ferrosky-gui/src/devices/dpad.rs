// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The mount direction pad: hold an arrow to move, release to stop.
//!
//! The pad is one focus stop. While it has focus the arrow keys move the mount for as long as
//! they are down. Every way a hold can end (release, the pointer leaving the cell, the window
//! losing focus, a rate change, a disabled pad) sends a rate of 0 at once, and the daemon stops
//! an axis that is not refreshed within 1.5 s anyway. North is up, East left and West right, as
//! on a sky chart; the `telescope.reverseRa` and `telescope.reverseDec` profile flags swap them
//! in the daemon.

use crate::i18n::tr;
use crate::theme::{
    self,
    components::{Button, Glyph, focus_ring},
};
use crate::ui_preferences::Language;
use eframe::egui::{self, Key, Role, Sense, WidgetInfo, vec2};
use ferrosky_proto::PulseDirectionDto;
use std::time::{Duration, Instant};

/// Sidereal rate in degrees per second.
pub(crate) const SIDEREAL_DEG_S: f64 = 0.004_178;
/// A held direction repeats this often; the daemon requires a repeat at least every second.
pub(crate) const REPEAT: Duration = Duration::from_millis(500);

/// One rate preset of the pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Preset {
    /// A multiple of the sidereal rate.
    Multiple(u32),
    /// The fastest rate the mount reports.
    Max,
}

/// The rate presets in the order of the segmented row.
pub(crate) const PRESETS: [Preset; 4] = [
    Preset::Multiple(2),
    Preset::Multiple(16),
    Preset::Multiple(64),
    Preset::Max,
];

/// Index of 16x, the default preset.
pub(crate) const DEFAULT_PRESET: usize = 1;

impl Preset {
    /// The rate in degrees per second for a mount whose fastest axis rate is `max_deg_s`.
    pub(crate) fn rate_deg_s(self, max_deg_s: f64) -> f64 {
        match self {
            Self::Multiple(n) => (f64::from(n) * SIDEREAL_DEG_S).min(max_deg_s),
            Self::Max => max_deg_s,
        }
    }

    /// Whether the mount can move at this preset (`Max` always can).
    pub(crate) fn available(self, max_deg_s: f64) -> bool {
        match self {
            Self::Multiple(n) => f64::from(n) * SIDEREAL_DEG_S <= max_deg_s + 1e-9,
            Self::Max => true,
        }
    }
}

/// The directions of the pad in the order the held state is stored.
const DIRECTIONS: [PulseDirectionDto; 4] = [
    PulseDirectionDto::North,
    PulseDirectionDto::South,
    PulseDirectionDto::East,
    PulseDirectionDto::West,
];

/// One `mount.jog` message to send.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Jog {
    /// The direction.
    pub(crate) direction: PulseDirectionDto,
    /// The rate in degrees per second; 0 stops the axis.
    pub(crate) rate_deg_s: f64,
}

#[derive(Clone, Copy)]
struct Held {
    direction: PulseDirectionDto,
    sent: Instant,
}

/// What is held now and when it was last sent.
#[derive(Default)]
pub(crate) struct Pad {
    held: Vec<Held>,
    rate_deg_s: f64,
}

impl Pad {
    /// Whether any direction is held.
    pub(crate) fn is_held(&self) -> bool {
        !self.held.is_empty()
    }

    /// Whether `direction` is held.
    #[cfg(test)]
    pub(crate) fn holds(&self, direction: PulseDirectionDto) -> bool {
        self.held.iter().any(|held| held.direction == direction)
    }

    /// Compare what the user holds now (`wanted`, in `DIRECTIONS` order) with what was sent and
    /// return the messages to send: a start, a repeat every [`REPEAT`], or a stop.
    pub(crate) fn step(&mut self, wanted: [bool; 4], rate_deg_s: f64, now: Instant) -> Vec<Jog> {
        let mut jogs = Vec::new();
        // A new rate ends every hold: the user presses again at the new rate.
        if (rate_deg_s - self.rate_deg_s).abs() > f64::EPSILON {
            jogs.extend(self.release_all());
            self.rate_deg_s = rate_deg_s;
        }
        // Opposite directions of one axis cancel.
        let mut wanted = wanted;
        for (a, b) in [(0, 1), (2, 3)] {
            if wanted[a] && wanted[b] {
                wanted[a] = false;
                wanted[b] = false;
            }
        }
        self.held.retain(|held| {
            let index = index(held.direction);
            if wanted[index] {
                return true;
            }
            jogs.push(Jog {
                direction: held.direction,
                rate_deg_s: 0.0,
            });
            false
        });
        for (index, direction) in DIRECTIONS.into_iter().enumerate() {
            if !wanted[index] {
                continue;
            }
            match self
                .held
                .iter_mut()
                .find(|held| held.direction == direction)
            {
                Some(held) if now.duration_since(held.sent) >= REPEAT => {
                    held.sent = now;
                    jogs.push(Jog {
                        direction,
                        rate_deg_s,
                    });
                }
                Some(_) => {}
                None => {
                    self.held.push(Held {
                        direction,
                        sent: now,
                    });
                    jogs.push(Jog {
                        direction,
                        rate_deg_s,
                    });
                }
            }
        }
        jogs
    }

    /// Stop everything that is held.
    pub(crate) fn release_all(&mut self) -> Vec<Jog> {
        self.held
            .drain(..)
            .map(|held| Jog {
                direction: held.direction,
                rate_deg_s: 0.0,
            })
            .collect()
    }
}

fn index(direction: PulseDirectionDto) -> usize {
    DIRECTIONS
        .iter()
        .position(|candidate| *candidate == direction)
        .unwrap_or(0)
}

/// What the pad shows and allows this frame.
pub(crate) struct View {
    /// The arrows can start a move.
    pub(crate) arrows_enabled: bool,
    /// Stop can be pressed (the mount is connected).
    pub(crate) stop_enabled: bool,
    /// The rate of a move, degrees per second.
    pub(crate) rate_deg_s: f64,
    /// The words of the rate, for the screen reader name of the pad.
    pub(crate) rate_label: String,
    /// Keys 1 to 4 choose a preset while the pad has focus: the available preset indices.
    pub(crate) presets: Vec<usize>,
}

/// The result of one frame of the pad.
#[derive(Default)]
pub(crate) struct Output {
    /// Messages to send now.
    pub(crate) jogs: Vec<Jog>,
    /// Stop was pressed (button, Space or Enter): stop both axes and abort slews.
    pub(crate) stop: bool,
    /// A preset key was pressed: the index into [`PRESETS`].
    pub(crate) preset: Option<usize>,
}

#[allow(
    clippy::too_many_lines,
    reason = "one pad: grid, keys, focus and window rules"
)]
/// Draw the 3 x 3 grid and return what the user did.
pub(crate) fn show(pad: &mut Pad, ui: &mut egui::Ui, view: &View, language: Language) -> Output {
    let tokens = theme::tokens(ui.ctx());
    let cell = tokens.size.dpad_cell.max(tokens.size.hit_min);
    let gap = tokens.space.inline;
    let id = ui.make_persistent_id("rig-dpad");
    let focused = ui.memory(|memory| memory.has_focus(id));
    let mut keys = [false; 4];
    if focused && view.arrows_enabled {
        // North is up, East is left: the left arrow key moves East.
        ui.input(|input| {
            if !input.modifiers.any() {
                keys = [
                    input.key_down(Key::ArrowUp),
                    input.key_down(Key::ArrowDown),
                    input.key_down(Key::ArrowLeft),
                    input.key_down(Key::ArrowRight),
                ];
            }
        });
    }
    let mut output = Output::default();
    let mut pointer = [false; 4];
    let mut stop = false;
    let grid = ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        for row in 0..3 {
            ui.horizontal(|ui| {
                for column in 0..3 {
                    let slot = match (row, column) {
                        (0, 1) => Some(PulseDirectionDto::North),
                        (1, 0) => Some(PulseDirectionDto::East),
                        (1, 2) => Some(PulseDirectionDto::West),
                        (2, 1) => Some(PulseDirectionDto::South),
                        _ => None,
                    };
                    if let Some(direction) = slot {
                        let down = arrow(ui, direction, cell, view.arrows_enabled, keys, language);
                        pointer[index(direction)] = down;
                    } else if (row, column) == (1, 1) {
                        let response = ui.add_enabled(
                            view.stop_enabled,
                            Button::danger(language.t("devices-dpad-stop"))
                                .width(cell)
                                .min_height(cell)
                                .padding_x(crate::theme::space(ui).inline / 4.0)
                                .skip_tab()
                                .accessible_name(language.t("devices-dpad-stop-name")),
                        );
                        stop = response.clicked();
                    } else {
                        ui.allocate_space(vec2(cell, cell));
                    }
                }
            });
        }
    });
    let name = tr!(
        language,
        "devices-dpad-name",
        rate = view.rate_label.as_str()
    );
    let group = ui.interact(grid.response.rect, id, Sense::focusable_noninteractive());
    group.widget_info(|| WidgetInfo::labeled(Role::Unknown, view.arrows_enabled, &name));
    if group.has_focus() {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..egui::EventFilter::default()
                },
            );
        });
        if view.stop_enabled
            && ui.input(|input| input.key_pressed(Key::Space) || input.key_pressed(Key::Enter))
        {
            stop = true;
        }
        for (slot, key) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4]
            .into_iter()
            .enumerate()
        {
            if let Some(preset) = view.presets.get(slot)
                && ui.input(|input| input.key_pressed(key))
            {
                output.preset = Some(*preset);
            }
        }
    }
    focus_ring(ui, &group);
    let window_focused = ui.input(|input| input.focused);
    let mut wanted = [false; 4];
    for (slot, (pointer, key)) in wanted.iter_mut().zip(pointer.into_iter().zip(keys)) {
        *slot = pointer || key;
    }
    if !view.arrows_enabled || !window_focused || stop {
        wanted = [false; 4];
    }
    output.jogs = pad.step(wanted, view.rate_deg_s, Instant::now());
    if pad.is_held() {
        ui.ctx().request_repaint_after(REPEAT);
    }
    output.stop = stop;
    output
}

/// One arrow cell. Returns whether it is held down now by the pointer.
fn arrow(
    ui: &mut egui::Ui,
    direction: PulseDirectionDto,
    cell: f32,
    enabled: bool,
    keys: [bool; 4],
    language: Language,
) -> bool {
    let (glyph, letter, name) = match direction {
        PulseDirectionDto::North => (
            Glyph::ArrowUp,
            language.t("devices-dpad-letter-north"),
            language.t("devices-dpad-move-north"),
        ),
        PulseDirectionDto::South => (
            Glyph::ArrowDown,
            language.t("devices-dpad-letter-south"),
            language.t("devices-dpad-move-south"),
        ),
        PulseDirectionDto::East => (
            Glyph::ArrowLeft,
            language.t("devices-dpad-letter-east"),
            language.t("devices-dpad-move-east"),
        ),
        PulseDirectionDto::West => (
            Glyph::ArrowRight,
            language.t("devices-dpad-letter-west"),
            language.t("devices-dpad-move-west"),
        ),
    };
    let response = ui.add_enabled(
        enabled,
        Button::secondary(letter)
            .glyph(glyph)
            .width(cell)
            .min_height(cell)
            .skip_tab()
            .active(keys[index(direction)])
            .accessible_name(name),
    );
    enabled && response.is_pointer_button_down_on() && ui.rect_contains_pointer(response.rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(base: Instant, millis: u64) -> Instant {
        base + Duration::from_millis(millis)
    }

    #[test]
    fn a_hold_starts_repeats_and_stops_on_release() {
        let mut pad = Pad::default();
        let t0 = Instant::now();
        let held = [true, false, false, false];
        let start = pad.step(held, 0.07, t0);
        assert_eq!(
            start,
            vec![Jog {
                direction: PulseDirectionDto::North,
                rate_deg_s: 0.07
            }]
        );
        assert_eq!(pad.step(held, 0.07, ms(t0, 300)), vec![]);
        assert_eq!(pad.step(held, 0.07, ms(t0, 520)).len(), 1);
        let stop = pad.step([false; 4], 0.07, ms(t0, 600));
        assert_eq!(
            stop,
            vec![Jog {
                direction: PulseDirectionDto::North,
                rate_deg_s: 0.0
            }]
        );
        assert!(!pad.is_held());
        assert_eq!(pad.step([false; 4], 0.07, ms(t0, 700)), vec![]);
    }

    #[test]
    fn two_axes_move_together_and_opposites_cancel() {
        let mut pad = Pad::default();
        let t0 = Instant::now();
        let diagonal = pad.step([true, false, true, false], 0.07, t0);
        assert_eq!(diagonal.len(), 2);
        assert!(pad.holds(PulseDirectionDto::North) && pad.holds(PulseDirectionDto::East));
        let cancelled = pad.step([true, true, true, false], 0.07, ms(t0, 100));
        // North and South cancel; East stays held.
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].direction, PulseDirectionDto::North);
        assert_eq!(cancelled[0].rate_deg_s, 0.0);
        assert!(pad.holds(PulseDirectionDto::East));
    }

    #[test]
    fn a_rate_change_stops_the_hold() {
        let mut pad = Pad::default();
        let t0 = Instant::now();
        pad.step([false, false, false, true], 0.07, t0);
        let jogs = pad.step([false, false, false, true], 0.5, ms(t0, 50));
        assert_eq!(jogs[0].rate_deg_s, 0.0);
        // The button is still down, so it starts again at the new rate.
        assert_eq!(jogs[1].rate_deg_s, 0.5);
        assert!(pad.holds(PulseDirectionDto::West));
    }

    #[test]
    fn presets_above_the_mount_maximum_are_hidden() {
        let max = 0.2;
        let visible: Vec<_> = PRESETS
            .into_iter()
            .filter(|preset| preset.available(max))
            .collect();
        assert_eq!(
            visible,
            vec![Preset::Multiple(2), Preset::Multiple(16), Preset::Max]
        );
        assert!((Preset::Multiple(16).rate_deg_s(max) - 16.0 * SIDEREAL_DEG_S).abs() < 1e-12);
        assert!((Preset::Max.rate_deg_s(max) - max).abs() < 1e-12);
    }
}
