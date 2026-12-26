// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/DecDirectionPolicy.cs

//! Choose a declination correction direction from the measured open-loop drift.

use crate::core::{
    clock::Time,
    directions::{DecGuideDirection, GuideDirection},
};

use super::dec_drift_estimator::DriftEstimate;

/// Minimum drift significance, in standard uncertainties, for a direction to hold.
pub const SIGNIFICANCE_SIGMAS: f64 = 2.5;
const DRIFT_FLOOR_SEC: f64 = 30.0;
const FLOOR_SIGMAS: f64 = 1.0;
const KEEP_SIGMAS: f64 = 1.0;
const RMS_FRAMES: f64 = 50.0;
const SUMMARY_FRAMES: u32 = 100;

/// Reasons reported by the declination direction policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecDirectionNoteKind {
    /// The picked direction changed.
    Switch,
    /// Both directions were temporarily enabled to recover a large error.
    ValveOpened,
    /// The error crossed the lock point and one-direction guiding resumed.
    ValveClosed,
    /// The direction was explicitly forgotten.
    Reset,
    /// Periodic summary for the guide log.
    Summary,
}

/// A diagnostic from the direction policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecDirectionNote {
    /// Event type.
    pub kind: DecDirectionNoteKind,
    /// Human-readable guide log detail.
    pub message: String,
}

/// Snapshot of the effective declination direction and its drift estimate.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DecDirectionState {
    /// Picked direction. Both means the drift is still being measured.
    pub direction: DecGuideDirection,
    /// Whether a large error temporarily enables both directions.
    pub valve_open: bool,
    /// Open-loop drift in pixels per second.
    pub drift_px_per_sec: Option<f64>,
    /// Standard error of the drift, in pixels per second.
    pub drift_sigma_px_per_sec: Option<f64>,
    /// Direction changes since reset, including the initial pick.
    pub switches: u32,
    /// Times both directions were temporarily enabled.
    pub valve_openings: u32,
}

/// Select which declination pulses to allow and temporarily relax that restriction on a large error.
#[derive(Clone, Debug, Default)]
pub struct DecDirectionPolicy {
    notes: Vec<DecDirectionNote>,
    holding_since: Option<Time>,
    holding: DecGuideDirection,
    unsupported_since: Option<Time>,
    beyond_frames: u32,
    valve_frames: u32,
    square_sum: f64,
    square_weight: f64,
    frames_since_summary: u32,
    direction: DecGuideDirection,
    valve_open: bool,
    switches: u32,
    valve_openings: u32,
    faded: bool,
}

impl DecDirectionPolicy {
    /// Seconds a significant drift must hold before restricting pulses.
    pub const HOLD_FOR_SECONDS: f64 = 60.0;
    /// Seconds without support before leaving the current direction.
    pub const SWITCH_AFTER_SECONDS: f64 = 120.0;
    /// Consecutive frames beyond the forbidden-side limit that open the valve.
    pub const VALVE_FRAMES: u32 = 10;
    /// Minimum recovery threshold in pixels.
    pub const VALVE_MIN_PX: f64 = 1.5;
    /// Recovery threshold multiplier for the recent declination RMS.
    pub const VALVE_RMS_FACTOR: f64 = 3.0;

    /// Picked direction, even while the safety valve is open.
    #[must_use]
    pub const fn direction(&self) -> DecGuideDirection {
        self.direction
    }

    /// The allowed pulse direction. None permits both.
    #[must_use]
    pub const fn allowed(&self) -> Option<GuideDirection> {
        if self.valve_open {
            return None;
        }
        match self.direction {
            DecGuideDirection::North => Some(GuideDirection::North),
            DecGuideDirection::South => Some(GuideDirection::South),
            DecGuideDirection::Both => None,
        }
    }

    /// Whether the drift faded and both directions were picked after the initial restriction.
    #[must_use]
    pub const fn faded(&self) -> bool {
        self.faded
    }

    /// Recent declination RMS in pixels, omitting the currently uncorrectable side.
    #[must_use]
    pub fn recent_rms_px(&self) -> f64 {
        if self.square_weight > 0.0 {
            (self.square_sum / self.square_weight).sqrt()
        } else {
            0.0
        }
    }

    /// Error threshold in pixels beyond which the valve can open.
    #[must_use]
    pub fn valve_limit_px(&self) -> f64 {
        Self::VALVE_MIN_PX.max(Self::VALVE_RMS_FACTOR * self.recent_rms_px())
    }

    /// Current policy state for diagnostics.
    #[must_use]
    pub fn state(&self, drift: Option<DriftEstimate>) -> DecDirectionState {
        DecDirectionState {
            direction: self.direction,
            valve_open: self.valve_open,
            drift_px_per_sec: drift.map(|value| value.px_per_sec),
            drift_sigma_px_per_sec: drift.map(|value| value.sigma_px_per_sec),
            switches: self.switches,
            valve_openings: self.valve_openings,
        }
    }

    /// Reset direction and recovery history. Keep a pending hold when entering Drift mode.
    pub fn reset(&mut self, keep_hold: bool) {
        let (holding, holding_since) = if keep_hold {
            (self.holding, self.holding_since)
        } else {
            (DecGuideDirection::Both, None)
        };
        *self = Self {
            notes: self.take_notes(),
            holding,
            holding_since,
            ..Self::default()
        };
    }

    /// Drain diagnostic notes in chronological order.
    pub fn take_notes(&mut self) -> Vec<DecDirectionNote> {
        std::mem::take(&mut self.notes)
    }

    /// Record why the host reset its drift estimate.
    pub fn note_reset(&mut self, reason: &str) {
        self.note(
            DecDirectionNoteKind::Reset,
            format!("{reason}: both directions until a clear Dec drift is measured"),
        );
    }

    /// Track the hold while another guiding mode is active.
    pub fn observe(&mut self, now: Time, drift: Option<DriftEstimate>) {
        self.track_hold(now, holding_direction(drift));
    }

    /// Process a guide frame. Pixel scale is used only in diagnostic text.
    pub fn update(
        &mut self,
        now: Time,
        drift: Option<DriftEstimate>,
        offset_px: f64,
        settling: bool,
        pixel_scale: f64,
    ) {
        self.update_direction(now, drift, pixel_scale);
        if offset_px.is_finite() {
            self.update_valve(offset_px, settling);
            let uncorrectable = match self.direction {
                DecGuideDirection::South => offset_px < 0.0,
                DecGuideDirection::North => offset_px > 0.0,
                DecGuideDirection::Both => false,
            };
            if !settling && !self.valve_open && !uncorrectable {
                const WEIGHT: f64 = 1.0 - 1.0 / RMS_FRAMES;
                self.square_sum = WEIGHT * self.square_sum + offset_px * offset_px;
                self.square_weight = WEIGHT * self.square_weight + 1.0;
            }
        }
        self.frames_since_summary += 1;
        if self.frames_since_summary >= SUMMARY_FRAMES {
            self.frames_since_summary = 0;
            let direction = match self.direction {
                DecGuideDirection::Both => "both directions".to_owned(),
                direction => format!("{direction:?} only"),
            };
            let switch = if self.switches == 1 {
                "switch"
            } else {
                "switches"
            };
            let valve = if self.valve_open { "open" } else { "closed" };
            self.note(DecDirectionNoteKind::Summary, format!(
                "{}, {direction}, {} {switch}, valve {valve} (opened {}×), recent Dec RMS {:.2} px",
                drift_text(drift, pixel_scale), self.switches, self.valve_openings, self.recent_rms_px(),
            ));
        }
    }

    fn update_direction(&mut self, now: Time, drift: Option<DriftEstimate>, pixel_scale: f64) {
        let counter = holding_direction(drift);
        if self.direction == DecGuideDirection::Both {
            self.track_hold(now, counter);
            if self.holding_since.is_some_and(|since| {
                now.duration_since(since).as_secs_f64() >= Self::HOLD_FOR_SECONDS
            }) {
                self.change(
                    counter,
                    format!(
                        "guiding {counter:?} only: {}",
                        drift_text(drift, pixel_scale)
                    ),
                );
            }
            return;
        }
        if drift.is_some_and(|estimate| supports(estimate, self.direction)) {
            self.unsupported_since = None;
            return;
        }
        let since = *self.unsupported_since.get_or_insert(now);
        if now.duration_since(since).as_secs_f64() < Self::SWITCH_AFTER_SECONDS {
            return;
        }
        let since = format!(
            "the drift has not favoured {:?} for {:.0} min",
            self.direction,
            Self::SWITCH_AFTER_SECONDS / 60.0
        );
        let action = if counter == DecGuideDirection::Both {
            "both directions".to_owned()
        } else {
            format!("the drift reversed, guiding {counter:?} only")
        };
        self.change(
            counter,
            format!("{action} ({since}): {}", drift_text(drift, pixel_scale)),
        );
    }

    fn track_hold(&mut self, now: Time, direction: DecGuideDirection) {
        if direction != self.holding {
            self.holding = direction;
            self.holding_since = (direction != DecGuideDirection::Both).then_some(now);
        }
    }

    fn change(&mut self, next: DecGuideDirection, message: String) {
        self.faded |= next == DecGuideDirection::Both;
        self.direction = next;
        self.switches = self.switches.saturating_add(1);
        self.holding = DecGuideDirection::Both;
        self.holding_since = None;
        self.unsupported_since = None;
        self.beyond_frames = 0;
        if self.valve_open {
            self.valve_open = false;
            self.valve_frames = 0;
        }
        self.note(DecDirectionNoteKind::Switch, message);
    }

    fn update_valve(&mut self, offset: f64, settling: bool) {
        if self.direction == DecGuideDirection::Both {
            self.beyond_frames = 0;
            self.valve_open = false;
            return;
        }
        let forbidden = if self.direction == DecGuideDirection::South {
            -offset
        } else {
            offset
        };
        if self.valve_open {
            self.valve_frames = self.valve_frames.saturating_add(1);
            if forbidden <= 0.0 {
                self.valve_open = false;
                self.note(DecDirectionNoteKind::ValveClosed, format!(
                    "safety valve closed after {} frames: the Dec error is back ({offset:+.2} px), guiding {:?} only again",
                    self.valve_frames, self.direction,
                ));
                self.valve_frames = 0;
            }
            return;
        }

        let limit = self.valve_limit_px();
        self.beyond_frames = if !settling && forbidden > limit {
            self.beyond_frames + 1
        } else {
            0
        };
        if self.beyond_frames >= Self::VALVE_FRAMES {
            self.valve_open = true;
            self.valve_openings = self.valve_openings.saturating_add(1);
            self.beyond_frames = 0;
            self.valve_frames = 0;
            let side = if self.direction == DecGuideDirection::South {
                "North"
            } else {
                "South"
            };
            self.note(DecDirectionNoteKind::ValveOpened, format!(
                "safety valve: the Dec error stayed beyond {limit:.2} px on the {side} side for {} frames ({offset:+.2} px), both directions until it is back",
                Self::VALVE_FRAMES,
            ));
        }
    }

    fn note(&mut self, kind: DecDirectionNoteKind, message: String) {
        self.notes.push(DecDirectionNote { kind, message });
    }
}

fn counter(drift: f64) -> DecGuideDirection {
    if drift > 0.0 {
        DecGuideDirection::South
    } else {
        DecGuideDirection::North
    }
}

fn floor(drift: DriftEstimate) -> f64 {
    if drift.noise_px.is_finite() {
        drift.noise_px / DRIFT_FLOOR_SEC
    } else {
        0.0
    }
}

fn holding_direction(drift: Option<DriftEstimate>) -> DecGuideDirection {
    drift
        .filter(|d| {
            d.px_per_sec != 0.0
                && d.sigmas() >= SIGNIFICANCE_SIGMAS
                && d.px_per_sec.abs() - FLOOR_SIGMAS * d.sigma_px_per_sec >= floor(*d)
        })
        .map_or(DecGuideDirection::Both, |d| counter(d.px_per_sec))
}

fn supports(drift: DriftEstimate, direction: DecGuideDirection) -> bool {
    drift.px_per_sec != 0.0
        && drift.sigmas() >= KEEP_SIGMAS
        && counter(drift.px_per_sec) == direction
        && drift.px_per_sec.abs() + KEEP_SIGMAS * drift.sigma_px_per_sec >= floor(drift)
}

fn drift_text(drift: Option<DriftEstimate>, pixel_scale: f64) -> String {
    let Some(drift) = drift else {
        return "Dec drift not known yet".to_owned();
    };
    let towards = if drift.px_per_sec > 0.0 {
        "North"
    } else {
        "South"
    };
    let per_min = drift.px_per_sec.abs() * 60.0;
    let rate = if pixel_scale > 0.0 {
        format!("{:.2}″/min ({per_min:.3} px/min)", per_min * pixel_scale)
    } else {
        format!("{per_min:.3} px/min")
    };
    let sigmas = drift.sigmas();
    let significance = if sigmas == f64::INFINITY {
        "exact".to_owned()
    } else {
        format!("{sigmas:.1} σ")
    };
    format!(
        "Dec drift {rate} towards {towards} ({significance}, floor {:.3} px/min, {:.1} min)",
        floor(drift) * 60.0,
        drift.span_sec / 60.0
    )
}
