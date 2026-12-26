// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/PulseModelTests.cs

//! The pulse model learning from dithers on a synthetic mount whose pulse effects and Dec
//! backlash are known. The mount wanders and drifts, the measurement adds seeing, and a
//! proportional controller corrects every frame, as in real guiding.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::struct_excessive_bools,
    reason = "faithful port of the C# tests"
)]

use ferrosky_guide_engine::{
    algorithms::{
        pulse_model::{PulseModel, PulseModelState, PulseModelValues, PulseResponseSums},
        pulse_model_store::{PulseModelKey, PulseModelStore},
    },
    core::{clock::Time, directions::GuideDirection, pulse_command::PulseCommand},
    simulation::dotnet_random::DotnetRandom,
};
use jiff::SignedDuration;

fn t0() -> Time {
    "2026-09-29T20:00:00Z".parse().unwrap()
}

fn calibrated() -> Time {
    "2026-09-23T20:01:38Z".parse().unwrap()
}

fn plus_ms(t: Time, ms: i64) -> Time {
    t.checked_add(SignedDuration::from_millis(ms)).unwrap()
}

fn near(actual: f64, target: f64, tolerance: f64) {
    assert!(
        (actual - target).abs() <= tolerance,
        "{actual} differs from {target} by more than {tolerance}"
    );
}

fn describe(v: &PulseModelValues) -> String {
    let f = |x: Option<f64>| x.map_or(String::new(), |x| format!("{x:.3}"));
    format!(
        "in use: RA {:.3}, Dec {:.3}; estimated: RA {} ± {}, Dec {} ± {}, reversal loss {} ± {} px ({} windows)",
        v.ra_effect,
        v.dec_effect,
        f(v.ra.map(|e| e.effect)),
        f(v.ra.map(|e| e.effect_sigma)),
        f(v.dec.map(|e| e.effect)),
        f(v.dec.map(|e| e.effect_sigma)),
        f(v.dec.and_then(|e| e.reversal_loss_px)),
        f(v.dec.and_then(|e| e.reversal_loss_sigma_px)),
        f(v.dec.map(|e| e.windows)),
    )
}

/// Both axes of a mount guided by a proportional controller (gain 0.7) at 2.5 s frames.
struct Mount {
    ra_effect: f64,
    dec_effect: f64,
    dec_backlash_px: f64,
    seeing_px: f64,
    wander_px: f64,
    drift_px_per_frame: f64,
    use_model: bool,
    interrupt_every_window: bool,
    ra_only: bool,
    rng: DotnetRandom,
    ra: f64,
    dec: f64,
    dec_play: f64,
    now: Time,
}

const RATE: f64 = 2.419 / 1000.0;
const GAIN: f64 = 0.7;
const FRAMES_PER_DITHER: usize = 25;

impl Mount {
    fn new() -> Self {
        Self {
            ra_effect: 1.0,
            dec_effect: 1.0,
            dec_backlash_px: 0.0,
            seeing_px: 0.2,
            wander_px: 0.05,
            drift_px_per_frame: 0.01,
            use_model: false,
            interrupt_every_window: false,
            ra_only: false,
            rng: DotnetRandom::new(11),
            ra: 0.0,
            dec: 0.0,
            dec_play: 0.0,
            now: t0(),
        }
    }

    fn guide(&mut self, model: &mut PulseModel, dithers: usize) {
        for _ in 0..dithers {
            let d_ra = self.dither_offset();
            let d_dec = if self.ra_only {
                0.0
            } else {
                self.dither_offset()
            };
            self.ra += d_ra;
            self.dec += d_dec;
            model.dither_started(d_ra, d_dec);
            for f in 0..FRAMES_PER_DITHER {
                self.frame(model);
                if self.interrupt_every_window && f == usize::from(PulseModel::WINDOW_FRAMES) - 2 {
                    model.interrupt(false);
                }
            }
        }
    }

    fn dither_offset(&mut self) -> f64 {
        let sign = if self.rng.next_max(2) == 0 { -1.0 } else { 1.0 };
        sign * (1.0 + 3.0 * self.rng.next_double())
    }

    fn frame(&mut self, model: &mut PulseModel) {
        self.now = plus_ms(self.now, 2500);
        let z_ra = self.ra + self.gauss() * self.seeing_px;
        let z_dec = self.dec + self.gauss() * self.seeing_px;
        model.frame_measured(z_ra, z_dec, self.now);
        let v = if self.use_model {
            model.values()
        } else {
            PulseModelValues::NEUTRAL
        };
        let mut pulses = Vec::with_capacity(2);

        // corrections from the measured offsets (seeing included), sized with the rate in use
        let c_ra = GAIN * z_ra;
        let ra_ms = (c_ra.abs() / (RATE * v.ra_effect)).round() as i32;
        if ra_ms >= 20 {
            let direction = if c_ra > 0.0 {
                GuideDirection::West
            } else {
                GuideDirection::East
            };
            pulses.push(PulseCommand {
                direction,
                duration_ms: ra_ms,
            });
        }

        let c_dec = GAIN * z_dec;
        let dec_ms = (c_dec.abs() / (RATE * v.dec_effect)).round() as i32;
        if dec_ms >= 20 {
            let direction = if c_dec > 0.0 {
                GuideDirection::South
            } else {
                GuideDirection::North
            };
            pulses.push(PulseCommand {
                direction,
                duration_ms: dec_ms,
            });
        }

        model.pulses_sent(&pulses, RATE, RATE);
        for p in &pulses {
            let motion = f64::from(p.duration_ms) * RATE;
            match p.direction {
                GuideDirection::West => self.ra -= self.ra_effect * motion,
                GuideDirection::East => self.ra += self.ra_effect * motion,
                GuideDirection::South => {
                    let m = self.dec_effect * motion;
                    let taken = m.min(self.dec_play);
                    self.dec_play -= taken;
                    self.dec -= m - taken;
                }
                GuideDirection::North => {
                    let m = self.dec_effect * motion;
                    let taken = m.min(self.dec_backlash_px - self.dec_play);
                    self.dec_play += taken;
                    self.dec += m - taken;
                }
            }
        }

        self.ra += self.wander_px * self.gauss() + self.drift_px_per_frame;
        self.dec += self.wander_px * self.gauss() - self.drift_px_per_frame;
    }

    fn gauss(&mut self) -> f64 {
        let u1 = 1.0 - self.rng.next_double();
        let u2 = self.rng.next_double();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }
}

fn learns_effect_of_both_axes(backlash_px: f64) {
    let mut model = PulseModel::new();
    model.use_calibration(calibrated(), None);
    let mut mount = Mount::new();
    mount.ra_effect = 1.14;
    mount.dec_effect = 0.78;
    mount.dec_backlash_px = backlash_px;
    mount.guide(&mut model, 80);

    let v = model.values();
    println!("{}", describe(&v));
    let ra = v.ra.unwrap();
    let dec = v.dec.unwrap();
    near(ra.effect, 1.14, 2.5 * ra.effect_sigma);
    near(dec.effect, 0.78, 2.5 * dec.effect_sigma);

    // in use: the effect at the upper end of its uncertainty
    near(
        v.ra_effect,
        ra.effect + ra.effect_sigma,
        PulseModel::EFFECT_STEP,
    );
    near(
        v.dec_effect,
        dec.effect + dec.effect_sigma,
        PulseModel::EFFECT_STEP,
    );
    assert!(v.ra_effect > 1.14 - PulseModel::EFFECT_STEP);
    assert!(v.dec_effect > 0.78 - PulseModel::EFFECT_STEP);

    // the loss at a reversal is at most the backlash: the gear often turns inside it
    assert!(
        dec.reversal_loss_px.unwrap() < backlash_px + 2.0 * dec.reversal_loss_sigma_px.unwrap()
    );
}

#[test]
fn learns_the_effect_of_both_axes_whatever_the_dec_backlash_0_0() {
    learns_effect_of_both_axes(0.0);
}

#[test]
fn learns_the_effect_of_both_axes_whatever_the_dec_backlash_0_4() {
    learns_effect_of_both_axes(0.4);
}

#[test]
fn learns_the_effect_of_both_axes_whatever_the_dec_backlash_1_0() {
    learns_effect_of_both_axes(1.0);
}

#[test]
fn leaves_a_mount_that_moves_as_calibrated_about_alone() {
    let mut model = PulseModel::new();
    model.use_calibration(calibrated(), None);
    Mount::new().guide(&mut model, 80);

    let v = model.values();
    println!("{}", describe(&v));
    near(v.ra.unwrap().effect, 1.0, 0.05);
    near(v.dec.unwrap().effect, 1.0, 0.05);
    assert!((1.0..=1.06).contains(&v.ra_effect), "{}", v.ra_effect);
    assert!((1.0..=1.06).contains(&v.dec_effect), "{}", v.dec_effect);
}

#[test]
fn learns_the_same_while_its_values_size_the_pulses() {
    // the estimate is relative to the calibrated pulses that went out, so it must not drift
    // with its own use
    let mut model = PulseModel::new();
    model.use_calibration(calibrated(), None);
    let mut mount = Mount::new();
    mount.ra_effect = 1.14;
    mount.dec_effect = 0.78;
    mount.dec_backlash_px = 0.4;
    mount.use_model = true;
    mount.guide(&mut model, 120);

    let v = model.values();
    println!("{}", describe(&v));
    let ra = v.ra.unwrap();
    let dec = v.dec.unwrap();
    near(ra.effect, 1.14, 2.5 * ra.effect_sigma);
    near(dec.effect, 0.78, 2.5 * dec.effect_sigma);
    assert!(v.dec_effect > 0.78 - PulseModel::EFFECT_STEP);
}

#[test]
fn stays_neutral_until_it_has_enough_dithers() {
    let mut model = PulseModel::new();
    model.use_calibration(calibrated(), None);
    let mut mount = Mount::new();
    mount.ra_effect = 1.3;
    mount.dec_effect = 0.7;
    mount.dec_backlash_px = 0.5;
    mount.guide(&mut model, 8);
    assert!(model.values().is_neutral());

    mount.guide(&mut model, 30);
    assert!(!model.values().is_neutral());
}

#[test]
fn learns_nothing_from_interrupted_windows() {
    let mut model = PulseModel::new();
    model.use_calibration(calibrated(), None);
    let mut mount = Mount::new();
    mount.dec_effect = 0.7;
    mount.interrupt_every_window = true;
    mount.guide(&mut model, 40);

    assert!(model.values().ra.is_none());
    assert!(model.values().dec.is_none());
    assert_eq!(model.state(t0()).unwrap().dec.unwrap().weight, 0.0);
}

#[test]
fn a_dither_in_one_axis_teaches_only_that_axis() {
    let mut model = PulseModel::new();
    model.use_calibration(calibrated(), None);
    let mut mount = Mount::new();
    mount.ra_effect = 1.2;
    mount.ra_only = true;
    mount.guide(&mut model, 40);

    assert_eq!(model.state(t0()).unwrap().dec.unwrap().weight, 0.0);
    near(model.values().ra.unwrap().effect, 1.2, 0.06);
}

#[test]
fn resumes_from_the_stored_state_of_the_same_calibration_only() {
    let mut learned = PulseModel::new();
    learned.use_calibration(calibrated(), None);
    let mut mount = Mount::new();
    mount.ra_effect = 1.14;
    mount.dec_effect = 0.78;
    mount.dec_backlash_px = 0.4;
    mount.guide(&mut learned, 60);
    let stored = learned.state(t0()).unwrap();

    let mut same = PulseModel::new();
    assert!(same.use_calibration(plus_ms(calibrated(), 300), Some(&stored)));
    assert_eq!(same.values().ra, learned.values().ra);
    assert_eq!(same.values().dec, learned.values().dec);
    near(
        same.values().ra_effect,
        learned.values().ra_effect,
        PulseModel::EFFECT_STEP,
    );
    near(
        same.values().dec_effect,
        learned.values().dec_effect,
        PulseModel::EFFECT_STEP,
    );
    assert!(!same.values().is_neutral());

    let mut other = PulseModel::new();
    other.use_calibration(plus_ms(calibrated(), 3_600_000), Some(&stored));
    assert_eq!(other.values(), PulseModelValues::NEUTRAL);

    // the calibration in use again: nothing starts over
    assert!(!same.use_calibration(calibrated(), Some(&stored)));
}

#[test]
fn a_new_calibration_starts_over() {
    let mut model = PulseModel::new();
    model.use_calibration(calibrated(), None);
    let mut mount = Mount::new();
    mount.dec_effect = 0.78;
    mount.guide(&mut model, 40);
    assert!(!model.values().is_neutral());

    let state = model.state(t0());
    assert!(model.use_calibration(plus_ms(calibrated(), 86_400_000), state.as_ref()));
    assert_eq!(model.values(), PulseModelValues::NEUTRAL);
    assert_eq!(model.state(t0()).unwrap().dec.unwrap().weight, 0.0);
}

#[test]
fn store_round_trips_through_json() {
    let mut model = PulseModel::new();
    model.use_calibration(calibrated(), None);
    let mut mount = Mount::new();
    mount.ra_effect = 1.14;
    mount.dec_effect = 0.78;
    mount.dec_backlash_px = 0.4;
    mount.guide(&mut model, 30);
    let state = model.state(t0()).unwrap();
    let key = PulseModelKey::new("profile", "EQMod Mount");

    let mut store = PulseModelStore::new();
    store.set(&key, state.clone());
    let back = PulseModelStore::from_json(&store.to_json().unwrap())
        .unwrap()
        .get(&key)
        .unwrap()
        .clone();

    assert_eq!(back.calibration_timestamp, state.calibration_timestamp);
    assert_eq!(
        back.dec.as_ref().unwrap().zx,
        state.dec.as_ref().unwrap().zx
    );
    assert_eq!(
        back.dec.as_ref().unwrap().weight,
        state.dec.as_ref().unwrap().weight
    );
    let mut resumed = PulseModel::new();
    resumed.use_calibration(calibrated(), Some(&back));
    assert_eq!(resumed.values().ra, model.values().ra);
    assert_eq!(resumed.values().dec, model.values().dec);
}

#[test]
fn a_corrupted_stored_state_is_ignored() {
    let mut model = PulseModel::new();
    let mut zx = vec![f64::NAN];
    zx.extend([0.0; 15]);
    let bad = PulseModelState {
        calibration_timestamp: calibrated(),
        learned_at: t0(),
        dec: Some(PulseResponseSums {
            zx,
            zz: vec![0.0; 16],
            xx: vec![0.0; 16],
            zy: vec![0.0; 4],
            xy: vec![0.0; 4],
            weight: 20.0,
            ..PulseResponseSums::default()
        }),
        ra: Some(PulseResponseSums {
            zx: vec![1.0, 0.0],
            weight: 20.0,
            ..PulseResponseSums::default()
        }),
    };

    model.use_calibration(calibrated(), Some(&bad));
    assert_eq!(model.values(), PulseModelValues::NEUTRAL);
    assert_eq!(model.state(t0()).unwrap().dec.unwrap().weight, 0.0);
    assert_eq!(model.state(t0()).unwrap().ra.unwrap().weight, 0.0);
}

#[test]
fn the_effect_in_use_is_bounded() {
    let mut model = PulseModel::new();
    model.use_calibration(calibrated(), None);
    let mut mount = Mount::new();
    mount.ra_effect = 3.0;
    mount.dec_effect = 0.3;
    mount.guide(&mut model, 60);

    assert_eq!(model.values().ra_effect, PulseModel::MAX_EFFECT);
    assert_eq!(model.values().dec_effect, PulseModel::MIN_EFFECT);
}
