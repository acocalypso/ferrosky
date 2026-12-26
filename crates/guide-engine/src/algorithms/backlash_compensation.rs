// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2015 Bruce Waddington and Andy Galasso
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/BacklashCompensation.cs (PHD2 src/backlash_comp.cpp a6c02722)

//! Port of `Algorithms/BacklashCompensation.cs` (PHD2 `BacklashComp`, `BLCHistory`, `BLCEvent`).
//!
//! Dec backlash compensation: when the Dec direction reverses on a guide move, a fixed extra
//! pulse is added. In adaptive mode (ceiling - floor >= 20 ms) the follow-on deflections are
//! tracked and the pulse is increased by at most 10 % or decreased by at most 20 % per
//! adjustment, bounded by floor and ceiling.
//!
//! Call order per guide step (as in PHD2 `Mount::MoveOffset`): `track_results` with the raw Dec
//! offset before the algorithm runs, then `apply` with the algorithm's Dec distance and the
//! requested pulse duration (both from the
//! [`BacklashCompensation`](super::i_backlash_compensation::BacklashCompensation) trait,
//! which this struct implements).

use std::any::Any;

use serde::{Deserialize, Serialize};

use super::i_backlash_compensation as ibc;
use super::move_options::MoveOptions;
use super::pulse_limiter::SharedPulseLimiter;
use crate::core::clock::Time;
use crate::core::directions::GuideDirection;

/// A Dec backlash pulse the adaptive compensation arrived at (`pulse_ms`), and the configured
/// pulse it started from (`set_pulse_ms`). PHD2 writes the adjusted pulse over its setting; here
/// the setting stays, and the learned pulse is used only while the setting is still the one it
/// was learned from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BacklashState {
    /// The configured pulse the learning started from, ms.
    pub set_pulse_ms: i32,
    /// The learned pulse, ms.
    pub pulse_ms: i32,
}

/// One recorded backlash-compensation event (PHD2 `BLCEvent`).
#[derive(Debug, Clone, PartialEq)]
pub struct BacklashEvent {
    /// `[0]` = trigger deflection, `[1]` = first follow-on miss, `[2]` = optional second miss
    /// (time in seconds since the first event, miss in px).
    pub corrections: Vec<(i64, f64)>,
    /// The first follow-on miss was an overshoot.
    pub initial_overshoot: bool,
    /// The first follow-on miss was an undershoot.
    pub initial_undershoot: bool,
    /// Stiction was seen (second follow-on miss was an overshoot after an undershoot).
    pub stiction_seen: bool,
}

/// Minimum pulse (ms); small enough to effectively disable BLC.
pub const MIN_COMP_AMOUNT: i32 = 20;

/// Maximum pulse (ms).
pub const MAX_COMP_AMOUNT: i32 = 8000;

/// Dec backlash compensation (port of PHD2 `BacklashComp`).
#[derive(Debug)]
pub struct BacklashCompensation {
    limiter: Option<SharedPulseLimiter>,
    history: BlcHistory,
    comp_active: bool,
    last_direction: Option<GuideDirection>,
    adjustment_floor: i32,
    adjustment_ceiling: i32,
    pulse_width: i32,
    fixed_size: bool,
    time_base: Option<i64>,
    adjustment_count: i32,
}

impl BacklashCompensation {
    /// Creates a compensation.
    ///
    /// - `pulse_width_ms`: initial compensation pulse (ms).
    /// - `floor_ms`: adaptive floor; invalid values become 20.
    /// - `ceiling_ms`: adaptive ceiling; values below the pulse become `min(1.5 × pulse, 8000)`.
    /// - `enabled`: enabled; forced off when `pulse_width_ms` is 0 (PHD2 load behaviour).
    /// - `limiter`: optional limiter whose Dec max duration is raised to the pulse width when
    ///   needed.
    #[must_use]
    pub fn new(
        pulse_width_ms: i32,
        floor_ms: i32,
        ceiling_ms: i32,
        enabled: bool,
        limiter: Option<SharedPulseLimiter>,
    ) -> Self {
        let mut blc = Self {
            limiter,
            history: BlcHistory::default(),
            comp_active: pulse_width_ms > 0 && enabled,
            last_direction: None,
            adjustment_floor: 0,
            adjustment_ceiling: 0,
            pulse_width: 0,
            fixed_size: false,
            time_base: None,
            adjustment_count: 0,
        };
        blc.set_comp_values(pulse_width_ms, floor_ms, ceiling_ms);
        blc.last_direction = None;
        blc
    }

    /// A disabled compensation (C# `new BacklashCompensation(limiter: limiter)`).
    #[must_use]
    pub fn disabled(limiter: Option<SharedPulseLimiter>) -> Self {
        Self::new(0, 0, 0, false, limiter)
    }

    /// Adaptive floor, ms.
    #[must_use]
    pub fn floor_ms(&self) -> i32 {
        self.adjustment_floor
    }

    /// Adaptive ceiling, ms.
    #[must_use]
    pub fn ceiling_ms(&self) -> i32 {
        self.adjustment_ceiling
    }

    /// True when floor and ceiling are within 20 ms of each other (no adaptive adjustment).
    #[must_use]
    pub fn is_fixed_size(&self) -> bool {
        self.fixed_size
    }

    /// True while follow-on deflections of the last compensation are being recorded.
    #[must_use]
    pub fn tracking_window_open(&self) -> bool {
        self.history.window_open
    }

    /// Number of adaptive pulse adjustments made so far.
    #[must_use]
    pub fn adjustment_count(&self) -> i32 {
        self.adjustment_count
    }

    /// Recent compensation events (up to 10), oldest first.
    #[must_use]
    pub fn history(&self) -> Vec<BacklashEvent> {
        self.history.snapshot()
    }

    /// Smallest pulse, ms.
    #[must_use]
    pub fn pulse_min_value() -> i32 {
        MIN_COMP_AMOUNT
    }

    /// Largest pulse, ms.
    #[must_use]
    pub fn pulse_max_value() -> i32 {
        MAX_COMP_AMOUNT
    }

    /// The ceiling of the adaptive range for a pulse when none is set: 1.5 × the pulse, at most
    /// 8000 ms.
    #[must_use]
    pub fn default_ceiling(pulse_ms: i32) -> i32 {
        // (int)Math.Min(1.50 * pulseMs, MaxCompAmount)
        (1.50 * f64::from(pulse_ms)).min(f64::from(MAX_COMP_AMOUNT)) as i32
    }

    fn set_comp_values(&mut self, requested_size: i32, floor: i32, ceiling: i32) {
        self.pulse_width = requested_size.clamp(0, MAX_COMP_AMOUNT);

        // Deviation from PHD2: PHD2 compares the int floor with an unsigned constant, so a
        // negative floor slips through unchanged; here it becomes the 20 ms minimum like any
        // other floor below 20.
        if floor > self.pulse_width || floor < MIN_COMP_AMOUNT {
            // Coming from GA or user input makes no sense
            self.adjustment_floor = MIN_COMP_AMOUNT;
        } else {
            self.adjustment_floor = floor;
        }
        if ceiling < self.pulse_width {
            self.adjustment_ceiling = Self::default_ceiling(self.pulse_width);
        } else {
            self.adjustment_ceiling = ceiling.min(MAX_COMP_AMOUNT);
        }
        self.fixed_size = (self.adjustment_ceiling - self.adjustment_floor).abs() < MIN_COMP_AMOUNT;
        if let Some(limiter) = &self.limiter {
            let mut l = limiter.lock();
            if self.pulse_width > l.max_dec_duration_ms() && self.comp_active {
                l.set_max_dec_duration(self.pulse_width);
            }
        }
    }

    /// Sets pulse, floor and ceiling (ceiling 0 = compute default). Clears history on changes
    /// > 100 ms.
    pub fn set_pulse_width(&mut self, ms: i32, floor: i32, ceiling: i32) {
        if self.pulse_width != ms
            || self.adjustment_floor != floor
            || self.adjustment_ceiling != ceiling
        {
            let old_blc = self.pulse_width;
            self.set_comp_values(ms, floor, ceiling);
            if (self.pulse_width - old_blc).abs() > 100 {
                self.history.clear_history();
                self.history.close_window();
            }
        }
    }

    /// Switches the compensation on or off.
    pub fn enable(&mut self, enable: bool) {
        if self.comp_active != enable && enable {
            // Deviation from PHD2: PHD2 calls ResetBLCState() here while m_compActive is still
            // false, which makes the intended reset a no-op; we actually forget the stale
            // direction.
            self.comp_active = true;
            ibc::BacklashCompensation::reset_state(self);
        }

        self.comp_active = enable;
    }

    fn seconds(&mut self, now: Time) -> i64 {
        let s = now.as_second();
        let base = *self.time_base.get_or_insert(s);
        s - base
    }
}

/// C# `Round`: `(int)Math.Floor(x + 0.5)`.
fn round(x: f64) -> i32 {
    (x + 0.5).floor() as i32
}

impl ibc::BacklashCompensation for BacklashCompensation {
    fn is_enabled(&self) -> bool {
        self.comp_active
    }

    fn pulse_width_ms(&self) -> i32 {
        self.pulse_width
    }

    fn last_direction(&self) -> Option<GuideDirection> {
        self.last_direction
    }

    /// Records the raw Dec offset resulting from prior moves and adapts the pulse if needed
    /// (PHD2 `TrackBLCResults`). `dec_min_move` negative means none (treated as 0); `y_rate`
    /// is the calibrated Dec rate, px/ms; `now` is only recorded in the history.
    fn track_results(
        &mut self,
        o: MoveOptions,
        y_raw_offset: f64,
        dec_min_move: f64,
        y_rate: f64,
        now: Time,
    ) {
        if !self.comp_active {
            return;
        }

        if (o & MoveOptions::USE_BLC) == MoveOptions::NONE {
            // Calibration-type move that can move mount in Dec w/out notifying blc about
            // direction
            ibc::BacklashCompensation::reset_state(self);
            return;
        }

        // only track algorithm result moves, do not track "fast recovery after dither" moves
        // or deduced moves or AO bump moves
        let is_algo_result_move = (o & MoveOptions::ALGO_RESULT) != MoveOptions::NONE;
        if !is_algo_result_move {
            // non-algo blc move occurred before follow-up data were acquired for previous blc
            self.history.close_window();
            return;
        }

        if !self.history.window_open || self.fixed_size {
            return;
        }

        // Record the history even if residual error is zero. Sign convention has nothing to do
        // with N or S direction - only whether we needed more correction (+) or less (-)
        let dir = if y_raw_offset > 0.0 {
            GuideDirection::South
        } else {
            GuideDirection::North
        };
        let y_distance = y_raw_offset.abs();
        let miss = if Some(dir) == self.last_direction {
            y_distance
        } else {
            -y_distance
        };

        // Algo w/ no min-move returns -1 (Math.Max propagates NaN)
        let min_move = if dec_min_move.is_nan() {
            dec_min_move
        } else {
            dec_min_move.max(0.0)
        };

        let secs = self.seconds(now);
        self.history.add_deflection(secs, miss, min_move);

        let Some(adjustment) = self.history.adjustment_needed(miss, min_move, y_rate) else {
            return;
        };

        let nominal_blc = f64::from(self.pulse_width) + adjustment;
        let new_blc = if nominal_blc > f64::from(self.pulse_width) {
            round((f64::from(self.pulse_width) * 1.1).min(nominal_blc)).min(self.adjustment_ceiling)
        } else {
            round((0.8 * f64::from(self.pulse_width)).max(nominal_blc)).max(self.adjustment_floor)
        };

        self.adjustment_count += 1;
        let (floor, ceiling) = (self.adjustment_floor, self.adjustment_ceiling);
        self.set_comp_values(new_blc, floor, ceiling);
    }

    /// Adds the compensation pulse to `y_amount_ms` when the Dec direction reverses (PHD2
    /// `ApplyBacklashComp`). Returns the amount added (0 or the pulse width).
    fn apply(
        &mut self,
        o: MoveOptions,
        y_guide_distance: f64,
        y_amount_ms: &mut i32,
        now: Time,
    ) -> i32 {
        if (o & MoveOptions::USE_BLC) == MoveOptions::NONE {
            return 0;
        }
        if !self.comp_active || self.pulse_width <= 0 || y_guide_distance == 0.0 {
            return 0;
        }

        let mut added = 0;
        let dir = if y_guide_distance > 0.0 {
            GuideDirection::South
        } else {
            GuideDirection::North
        };
        let is_algo_result_move = (o & MoveOptions::ALGO_RESULT) != MoveOptions::NONE;

        if let Some(last) = self.last_direction
            && dir != last
        {
            *y_amount_ms += self.pulse_width;
            added = self.pulse_width;

            if is_algo_result_move {
                // Only track results or make adjustments for algorithm-controlled blc's
                let secs = self.seconds(now);
                self.history.record_new_blc_pulse(secs, y_guide_distance);
            } else {
                self.history.close_window();
            }
        }

        self.last_direction = Some(dir);
        added
    }

    /// Forgets the last direction (PHD2 `ResetBLCState`; called on guiding stop).
    fn reset_state(&mut self) {
        if self.comp_active {
            self.last_direction = None;
            self.history.close_window();
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug, Clone)]
struct BlcEvent {
    corrections: Vec<(i64, f64)>,
    initial_overshoot: bool,
    initial_undershoot: bool,
    stiction_seen: bool,
}

impl BlcEvent {
    fn new(time_secs: i64, amount: f64) -> Self {
        let mut corrections = Vec::with_capacity(3);
        corrections.push((time_secs, amount));
        Self {
            corrections,
            initial_overshoot: false,
            initial_undershoot: false,
            stiction_seen: false,
        }
    }

    fn info_count(&self) -> usize {
        self.corrections.len()
    }

    fn add_event_info(&mut self, time_secs: i64, amount: f64, min_move: f64) {
        // Correction[0] is the deflection that triggered the BLC in the first place.
        // Correction[1] is the first delta after the pulse was issued, Correction[2] is the
        // (optional) subsequent delta, needed to detect stiction
        if self.info_count() < 3 {
            self.corrections.push((time_secs, amount)); // Regardless of size relative to min-move
            if amount.abs() > min_move {
                if self.info_count() == 2 {
                    if amount > 0.0 {
                        self.initial_undershoot = true;
                    } else {
                        self.initial_overshoot = true;
                    }
                } else if self.info_count() == 3 {
                    // 2nd follow-on miss was an over-shoot
                    self.stiction_seen = amount < 0.0 && self.corrections[1].1 > 0.0;
                }
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct RecentStats {
    short_count: i32,
    long_count: i32,
    stiction_count: i32,
    avg_initial_miss: f64,
    avg_stiction_amount: f64,
}

#[derive(Debug, Default)]
struct BlcHistory {
    blc_events: Vec<BlcEvent>,
    /// C# `int blcIndex`; -1 is never assigned, 0 is the initial value.
    blc_index: usize,
    window_open: bool,
}

impl BlcHistory {
    const ENTRY_CAPACITY: usize = 3;
    const HISTORY_DEPTH: usize = 10;

    fn snapshot(&self) -> Vec<BacklashEvent> {
        self.blc_events
            .iter()
            .map(|e| BacklashEvent {
                corrections: e.corrections.clone(),
                initial_overshoot: e.initial_overshoot,
                initial_undershoot: e.initial_undershoot,
                stiction_seen: e.stiction_seen,
            })
            .collect()
    }

    fn close_window(&mut self) {
        self.window_open = false;
    }

    fn record_new_blc_pulse(&mut self, when: i64, trigger_deflection: f64) {
        if self.blc_events.len() >= Self::HISTORY_DEPTH {
            self.blc_events.remove(0);
        }
        self.blc_events
            .push(BlcEvent::new(when, trigger_deflection));
        self.blc_index = self.blc_events.len() - 1;
        self.window_open = true;
    }

    fn add_deflection(&mut self, when: i64, amt: f64, min_move: f64) -> bool {
        if self.blc_index < self.blc_events.len()
            && self.blc_events[self.blc_index].info_count() < Self::ENTRY_CAPACITY
        {
            self.blc_events[self.blc_index].add_event_info(when, amt, min_move);
            return true;
        }

        self.close_window();
        false
    }

    fn remove_oldest_overshoots(&mut self, how_many: i32) {
        for _ in 1..=how_many {
            for inx in 0..self.blc_events.len().saturating_sub(1) {
                if self.blc_events[inx].initial_overshoot {
                    self.blc_events.remove(inx);
                    self.blc_index = self.blc_events.len() - 1;
                    break;
                }
            }
        }
    }

    fn remove_oldest_stictions(&mut self, how_many: i32) {
        for _ in 1..=how_many {
            for inx in 0..self.blc_events.len().saturating_sub(1) {
                if self.blc_events[inx].stiction_seen {
                    self.blc_events.remove(inx);
                    self.blc_index = self.blc_events.len() - 1;
                    break;
                }
            }
        }
    }

    fn clear_history(&mut self) {
        self.blc_events.clear();
        self.close_window();
    }

    /// Stats over some number of recent events; also returns the average initial miss.
    fn get_stats(&self, num_events: usize, results: &mut RecentStats) -> f64 {
        let bottom = self.blc_index.saturating_sub(num_events - 1);
        let mut sum = 0.0;
        let mut stiction_sum = 0.0;
        let mut ct = 0;
        for inx in (bottom..=self.blc_index).rev() {
            let evt = &self.blc_events[inx];
            if evt.initial_overshoot {
                results.long_count += 1;
            } else {
                results.short_count += 1;
            }
            if evt.stiction_seen {
                results.stiction_count += 1;
                stiction_sum += evt.corrections[2].1;
            }

            // Average only the initial misses immediately following the blcs
            if evt.info_count() > 1 {
                sum += evt.corrections[1].1;
                ct += 1;
            }
        }

        results.avg_initial_miss = if ct > 0 { sum / f64::from(ct) } else { 0.0 };
        results.avg_stiction_amount = if results.stiction_count > 0 {
            stiction_sum / f64::from(results.stiction_count)
        } else {
            0.0
        };
        results.avg_initial_miss
    }

    /// Returns the correction (ms) when an adjustment is needed.
    fn adjustment_needed(&mut self, miss: f64, min_move: f64, y_rate: f64) -> Option<f64> {
        let mut adjust = false;
        let mut correction = 0.0;
        let mut stats = RecentStats::default();
        if self.blc_index >= self.blc_events.len() {
            return None;
        }

        let avg_init_miss = self.get_stats(Self::HISTORY_DEPTH, &mut stats);
        let curr_info_count = self.blc_events[self.blc_index].info_count();
        let curr_stiction_seen = self.blc_events[self.blc_index].stiction_seen;

        if miss.abs() >= min_move {
            // Most recent miss was big enough to look at
            // unsigned correction value: (int)(Math.Floor(Math.Abs(avgInitMiss) / yRate) + 0.5)
            let corr = ((avg_init_miss.abs() / y_rate).floor() + 0.5) as i32;
            if miss > 0.0 {
                // UNDER-SHOOT
                if avg_init_miss > 0.0 {
                    // Might want to increase the blc value - but check for stiction and
                    // history of over-corrections. Don't make any changes before getting two
                    // follow-on displacements after last BLC
                    if curr_info_count == Self::ENTRY_CAPACITY
                        && stats.stiction_count <= 2
                        && stats.long_count < 2
                    {
                        adjust = true;
                        correction = f64::from(corr);
                    }
                    // else: no adjustment because of stiction or over-shoot history
                } else {
                    // Under-shoot, no adjustment, avgInitialMiss <= 0
                    self.close_window();
                }
            } else {
                // OVER-SHOOT, miss < 0
                if curr_stiction_seen {
                    if stats.stiction_count > 1 {
                        // Seeing and low min-move can look like stiction, don't over-react
                        let stiction_corr = f64::from(
                            ((stats.avg_stiction_amount.abs() / y_rate).floor() + 0.5) as i32,
                        );
                        correction = -stiction_corr;
                        self.remove_oldest_stictions(1);
                        adjust = true;
                    }
                } else if stats.long_count > stats.short_count && self.blc_index >= 4 {
                    // Recent history of over-shoots
                    correction = -f64::from(corr);
                    self.remove_oldest_overshoots(2);
                    adjust = true;
                } else if avg_init_miss <= -0.1 {
                    // Average miss indicates over-shooting
                    correction = -f64::from(corr);
                    adjust = true;
                } else {
                    // Over-shoot, no adjustment based on avgInitialMiss
                    self.close_window();
                }
            }
        }

        if adjust {
            self.close_window();
            Some(correction)
        } else {
            None
        }
    }
}
