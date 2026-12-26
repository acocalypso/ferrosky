// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/PeriodicErrorTests.cs

//! The periodic-error estimator on a synthetic open-loop RA motion whose periodic error is known
//! exactly: a worm curve (fundamental + harmonics, RA-axis arcsec) against the RA axis angle, seen
//! on the guide camera × cos dec, plus drift, wander and seeing.

#![allow(
    clippy::cast_precision_loss,
    clippy::float_cmp,
    clippy::similar_names,
    clippy::many_single_char_names,
    reason = "faithful port of the C# tests: exact values and their names"
)]

use std::f64::consts::PI;
use std::path::Path;

use ferrosky_guide_engine::algorithms::periodic_error::{
    MAX_PERIOD_SECONDS, MAX_STORED_AMPLITUDE_ARCSEC, MAX_TEETH, MIN_PERIOD_SECONDS,
    PeriodicErrorContext, PeriodicErrorEstimator, PeriodicErrorModel, PeriodicErrorPhase,
};
use ferrosky_guide_engine::algorithms::periodic_error_store::{
    PeriodicErrorKey, PeriodicErrorStore,
};
use ferrosky_guide_engine::core::PierSide;
use ferrosky_guide_engine::core::sidereal::{DAY_SECONDS, HOUR_SECONDS};
use ferrosky_guide_engine::simulation::DotnetRandom;
use jiff::Timestamp;

const SECONDS_PER_SIDEREAL_HOUR: f64 = HOUR_SECONDS;

#[track_caller]
fn approx(actual: f64, expected: f64, tolerance: f64, because: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "expected {actual} to be within {tolerance} of {expected}: {because}"
    );
}

fn epoch() -> Timestamp {
    Timestamp::UNIX_EPOCH
}

fn key(profile: &str, mount: &str) -> PeriodicErrorKey {
    PeriodicErrorKey {
        profile_id: profile.to_owned(),
        mount_name: mount.to_owned(),
    }
}

#[test]
fn fits_the_curve_with_a_known_tooth_count() {
    let worm = Worm::teeth(180);
    let mut pe = PeriodicErrorEstimator::new(Some(180));
    let mut sky = Sky::new(worm);
    sky.run(&mut pe, 5.0, 1.0);
    assert!(!pe.is_significant(), "less than one cycle of data");

    sky.run(&mut pe, 7.0, 1.0);
    assert!(!pe.is_significant(), "the stability test needs two cycles");

    sky.run(&mut pe, 8.0, 1.0);
    assert!(pe.is_significant());
    assert!(pe.is_stable());
    assert!(pe.state(PeriodicErrorPhase::Ready, 0.0, None).stable);
    assert_eq!(pe.teeth(), Some(180));
    approx(pe.period_seconds().expect("a period"), 478.689, 0.01, "");
    approx(pe.amplitude(), worm.fundamental, 0.1 * worm.fundamental, "");
    let error = sky.prediction_rms(&pe);
    println!(
        "{}; prediction error {error:.3} px vs curve {:.3} px",
        pe.describe(),
        sky.curve_rms()
    );
    assert!(error < 0.15 * sky.curve_rms());
}

#[test]
fn detects_the_period_and_snaps_to_the_tooth_count() {
    let mut sky = Sky::new(Worm::teeth(180));
    let mut pe = PeriodicErrorEstimator::new(None);
    sky.run(&mut pe, 35.0, 1.0);
    assert_eq!(pe.period_seconds(), None, "less than five cycles");

    sky.run(&mut pe, 10.0, 1.0);
    let period = pe.period_seconds().expect("five cycles after 40 minutes");
    approx(period, 478.7, 0.01 * 478.7, "");

    sky.run(&mut pe, 95.0, 1.0);
    println!("{}", pe.take_notes().join(" | "));
    assert_eq!(pe.teeth(), Some(180));
    assert!(pe.is_significant());
}

#[test]
fn never_snaps_a_period_that_is_no_whole_tooth_count() {
    // 480 s = 179.5 teeth, as in the older simulator scenarios: no worm has that
    let mut sky = Sky::new(Worm::with_period(480.0));
    let mut pe = PeriodicErrorEstimator::new(None);
    sky.run(&mut pe, 120.0, 1.0);
    approx(pe.period_seconds().expect("a period"), 480.0, 5.0, "");
    assert_eq!(pe.teeth(), None);
}

#[test]
fn a_stored_curve_predicts_at_once_at_another_hour_angle() {
    let worm = Worm::teeth(144);
    let mut learn = PeriodicErrorEstimator::new(Some(144));
    Sky::new(worm).run(&mut learn, 30.0, 1.0);
    let model = learn.model_for_storage(epoch()).expect("a model");
    assert_eq!(model.teeth, Some(144));

    // another night, another target: a different hour angle and declination, no data yet
    let mut restored = PeriodicErrorEstimator::new(Some(144));
    assert!(restored.restore(&model));
    let mut elsewhere = Sky::new(worm);
    elsewhere.start_hours = 2.3;
    elsewhere.declination_deg = 55.0;
    let error = elsewhere.prediction_rms(&restored);
    println!(
        "restored: prediction error {error:.3} px vs curve {:.3} px",
        elsewhere.curve_rms()
    );
    assert!(error < 0.2 * elsewhere.curve_rms());

    assert!(
        !PeriodicErrorEstimator::new(Some(135)).restore(&model),
        "a different tooth count is another mount"
    );
}

#[test]
fn a_flip_keeps_the_phase_with_a_known_odd_tooth_count() {
    // 135 teeth: a flip turns the axis by 180°, which is 67.5 worm turns, half a cycle
    let worm = Worm::teeth(135);
    let mut pe = PeriodicErrorEstimator::new(Some(135));
    let mut sky = Sky::new(worm);
    sky.run(&mut pe, 25.0, 1.0);
    sky.side = PierSide::West;
    pe.start_segment();
    let error = sky.prediction_rms(&pe);
    println!(
        "after the flip: prediction error {error:.3} px vs curve {:.3} px",
        sky.curve_rms()
    );
    assert!(error < 0.2 * sky.curve_rms());
    assert!(pe.is_significant());
}

#[test]
fn a_flip_without_a_tooth_count_learns_the_phase_anew() {
    let mut sky = Sky::new(Worm::teeth(135));
    let mut pe = PeriodicErrorEstimator::new(None);
    sky.run(&mut pe, 60.0, 1.0);
    assert!(pe.is_significant());
    assert_eq!(pe.teeth(), None, "not precise enough after 60 minutes");

    sky.side = PierSide::West;
    pe.start_segment();
    sky.run(&mut pe, 1.0, 1.0);
    assert!(
        !pe.is_significant(),
        "the phase is re-learned after the flip"
    );
    assert!(pe.take_notes().iter().any(|n| n.contains("meridian flip")));
    sky.run(&mut pe, 15.0, 1.0);
    assert!(pe.is_significant());
}

#[test]
fn without_mount_information_the_phase_is_time_based_and_nothing_is_stored() {
    let mut sky = Sky::new(Worm::teeth(180));
    sky.with_axis = false;
    let mut pe = PeriodicErrorEstimator::new(Some(180));
    sky.run(&mut pe, 20.0, 1.0);
    assert!(pe.is_significant());
    assert!(
        pe.model_for_storage(epoch()).is_none(),
        "without the hour angle the curve has no worm position"
    );
    assert!(sky.prediction_rms(&pe) < 0.2 * sky.curve_rms());
}

#[test]
fn a_new_tooth_count_forgets_the_curve() {
    let mut pe = PeriodicErrorEstimator::new(Some(180));
    Sky::new(Worm::teeth(180)).run(&mut pe, 20.0, 1.0);
    assert!(pe.is_significant());

    pe.set_teeth(Some(180));
    assert!(pe.is_significant(), "the same tooth count keeps it");
    pe.set_teeth(Some(144));
    assert!(!pe.is_significant());
    approx(
        pe.period_seconds().expect("a period"),
        DAY_SECONDS / 144.0,
        1e-9,
        "",
    );
    pe.set_teeth(Some(0));
    assert_eq!(pe.period_seconds(), None, "0 = detect");
}

#[test]
fn fits_the_curve_with_a_period_set_in_seconds() {
    // a drive whose period is no whole tooth count (a strain wave gear, a belt): set in seconds,
    // never detected
    let worm = Worm::with_period(480.0);
    let mut pe = PeriodicErrorEstimator::new(None);
    pe.set_worm(None, Some(480.0));
    assert_eq!(pe.period_seconds(), Some(480.0), "set, not detected");
    assert_eq!(pe.teeth(), None);
    let mut sky = Sky::new(worm);
    sky.run(&mut pe, 25.0, 1.0);
    assert!(
        pe.is_significant(),
        "the curve of a set period needs two cycles, like a set tooth count"
    );
    assert_eq!(pe.period_seconds(), Some(480.0));
    assert_eq!(pe.teeth(), None, "a period is no tooth count");
    assert_eq!(
        pe.state(PeriodicErrorPhase::Ready, 0.0, None)
            .period_seconds,
        Some(480.0)
    );
    assert!(sky.prediction_rms(&pe) < 0.15 * sky.curve_rms());

    pe.forget();
    assert_eq!(
        pe.period_seconds(),
        Some(480.0),
        "forgetting the curve keeps the set period"
    );
}

#[test]
fn a_flip_with_a_period_set_in_seconds_learns_the_phase_anew() {
    let mut sky = Sky::new(Worm::with_period(480.0));
    let mut pe = PeriodicErrorEstimator::new(None);
    pe.set_worm(None, Some(480.0));
    sky.run(&mut pe, 25.0, 1.0);
    assert!(pe.is_significant());

    sky.side = PierSide::West;
    pe.start_segment();
    sky.run(&mut pe, 1.0, 1.0);
    assert!(
        !pe.is_significant(),
        "without a tooth count the phase is re-learned after the flip"
    );
    assert!(
        pe.take_notes()
            .iter()
            .any(|n| n.contains("meridian flip without a known tooth count"))
    );
    assert_eq!(pe.period_seconds(), Some(480.0));
    sky.run(&mut pe, 20.0, 1.0);
    assert!(pe.is_significant());
}

#[test]
fn a_period_set_in_seconds_and_the_tooth_count_change_the_worm() {
    let mut pe = PeriodicErrorEstimator::new(None);
    pe.set_worm(None, Some(480.0));
    Sky::new(Worm::with_period(480.0)).run(&mut pe, 25.0, 1.0);
    assert!(pe.is_significant());

    pe.set_worm(None, Some(480.0));
    assert!(pe.is_significant(), "the same period keeps it");
    pe.set_worm(Some(180), Some(480.0));
    assert!(!pe.is_significant(), "a tooth count wins over the period");
    assert_eq!(pe.teeth(), Some(180));
    approx(
        pe.period_seconds().expect("a period"),
        DAY_SECONDS / 180.0,
        1e-9,
        "",
    );
    pe.set_worm(None, Some(100.0));
    assert_eq!(
        pe.period_seconds(),
        None,
        "shorter than {MIN_PERIOD_SECONDS} s: detect"
    );
    pe.set_worm(None, Some(0.0));
    assert_eq!(pe.period_seconds(), None, "0 = detect");
}

#[test]
fn a_stored_curve_is_restored_with_a_period_set_close_to_its_own() {
    let mut learn = PeriodicErrorEstimator::new(Some(180));
    Sky::new(Worm::teeth(180)).run(&mut learn, 30.0, 1.0);
    let model = learn.model_for_storage(epoch()).expect("a model");
    approx(model.period_seconds, 478.69, 0.01, "");

    let mut close = PeriodicErrorEstimator::new(None);
    close.set_worm(None, Some(478.7));
    assert!(close.restore(&model), "the same worm, its period rounded");
    assert_eq!(close.period_seconds(), Some(478.7), "the set period stays");
    assert_eq!(close.teeth(), None);
    assert!(close.is_significant());

    let mut off = PeriodicErrorEstimator::new(None);
    off.set_worm(None, Some(478.0));
    assert!(
        !off.restore(&model),
        "0.26 worm turns per axis turn off: the phase would not hold over the sky"
    );
    assert_eq!(off.period_seconds(), Some(478.0));
}

#[test]
fn a_curve_stored_in_seconds_is_restored_with_the_tooth_count_of_its_period() {
    // teeth → seconds → teeth: the curve is stored again without the tooth count in between
    let mut learn = PeriodicErrorEstimator::new(Some(180));
    Sky::new(Worm::teeth(180)).run(&mut learn, 30.0, 1.0);
    let in_teeth = learn.model_for_storage(epoch()).expect("a model");

    let mut seconds = PeriodicErrorEstimator::new(None);
    seconds.set_worm(None, Some(478.7));
    assert!(seconds.restore(&in_teeth));
    Sky::new(Worm::teeth(180)).run(&mut seconds, 30.0, 1.0);
    let in_seconds = seconds
        .model_for_storage(epoch())
        .expect("verified again with the period in seconds");
    assert_eq!(in_seconds.teeth, None);

    let mut teeth = PeriodicErrorEstimator::new(Some(180));
    assert!(teeth.restore(&in_seconds), "478.7 s are 180 teeth");
    assert_eq!(teeth.teeth(), Some(180), "the set tooth count stays");
    approx(
        teeth.period_seconds().expect("a period"),
        DAY_SECONDS / 180.0,
        1e-9,
        "",
    );
    assert!(teeth.is_significant());

    assert!(
        !PeriodicErrorEstimator::new(Some(181)).restore(&in_seconds),
        "one tooth off"
    );
    assert!(
        !PeriodicErrorEstimator::new(Some(181)).restore(&in_teeth),
        "a curve with a different tooth count, as before"
    );
}

#[test]
fn the_store_keeps_one_curve_per_profile_and_mount() {
    let mut learn = PeriodicErrorEstimator::new(Some(180));
    Sky::new(Worm::teeth(180)).run(&mut learn, 20.0, 1.0);
    let at: Timestamp = "2026-09-26T22:00:00Z".parse().expect("a time");
    let model = learn.model_for_storage(at).expect("a model");
    let mut store = PeriodicErrorStore::new();
    store.set(key("profile-1", "EQ6-R"), model.clone());
    store.set(
        key("profile-1", "AM5"),
        PeriodicErrorModel {
            teeth: Some(288),
            period_seconds: 299.2,
            ..model.clone()
        },
    );

    let mut loaded =
        PeriodicErrorStore::from_json(&store.to_json().expect("json")).expect("a store");
    assert_eq!(loaded.len(), 2);
    let back = loaded
        .get(&key("profile-1", "EQ6-R"))
        .expect("the EQ6-R curve")
        .clone();
    assert_eq!(back, model);
    assert!(PeriodicErrorEstimator::new(Some(180)).restore(&back));
    assert!(loaded.get(&key("profile-2", "EQ6-R")).is_none());

    assert!(loaded.remove(&key("profile-1", "AM5")));
    assert_eq!(
        PeriodicErrorStore::from_json(&loaded.to_json().expect("json"))
            .expect("a store")
            .len(),
        1
    );
    assert_eq!(
        PeriodicErrorStore::from_json(
            r#"{"version":1,"entries":[{"key":{"profileId":"p","mountName":"m"},"model":{"periodSeconds":0}}]}"#
        )
        .expect("a store")
        .len(),
        0,
        "an unusable entry is dropped"
    );
}

fn good_model() -> PeriodicErrorModel {
    PeriodicErrorModel {
        teeth: Some(180),
        period_seconds: 478.69,
        sin: vec![0.7, 0.2, 0.05],
        cos: vec![0.3, 0.1, 0.0],
        cycles: 25.0,
        learned_at: epoch(),
    }
}

#[test]
fn a_corrupted_stored_curve_is_discarded() {
    let good = good_model();
    assert_eq!(PeriodicErrorEstimator::invalid(&good), None);
    let bad = [
        PeriodicErrorModel {
            sin: vec![f64::NAN, 0.2, 0.05],
            ..good.clone()
        },
        PeriodicErrorModel {
            cos: vec![0.3, f64::INFINITY, 0.0],
            ..good.clone()
        },
        PeriodicErrorModel {
            cycles: f64::NAN,
            ..good.clone()
        },
        PeriodicErrorModel {
            teeth: Some(0),
            ..good.clone()
        },
        PeriodicErrorModel {
            teeth: Some(MAX_TEETH + 1),
            ..good.clone()
        },
        PeriodicErrorModel {
            teeth: None,
            period_seconds: 60.0,
            ..good.clone()
        },
        PeriodicErrorModel {
            teeth: None,
            period_seconds: f64::NAN,
            ..good.clone()
        },
        PeriodicErrorModel {
            sin: vec![MAX_STORED_AMPLITUDE_ARCSEC + 1.0, 0.2, 0.05],
            ..good.clone()
        },
        PeriodicErrorModel {
            sin: vec![0.7, 0.2],
            ..good.clone()
        },
    ];
    for model in &bad {
        let mut pe = PeriodicErrorEstimator::new(None);
        assert!(!pe.restore(model));
        let notes = pe.take_notes();
        assert_eq!(
            notes
                .iter()
                .filter(|n| n.starts_with("stored periodic error model discarded: "))
                .count(),
            1
        );
        assert_eq!(notes.len(), 1);
        assert!(!pe.is_significant());
    }

    // the JSON store keeps named literals such as NaN; the estimator refuses them
    let mut store = PeriodicErrorStore::new();
    store.set(key("p", "m"), bad[0].clone());
    let loaded = PeriodicErrorStore::from_json(&store.to_json().expect("json"))
        .expect("a store")
        .get(&key("p", "m"))
        .expect("the curve")
        .clone();
    assert!(!PeriodicErrorEstimator::new(Some(180)).restore(&loaded));
}

fn the_users_night_takes_no_wobble_for_a_worm(hour_angle: bool) {
    // a real night (EQMod, 180-tooth worm of 478.7 s, 3.11″/px, Dec 56.8, 2 s frames): the worm is
    // there but weak (0.4-0.9″), stronger is an irregular ~12 min wobble (0.5-2″) over a red
    // wander of ±4 px; the old detection took it for a 769 s worm (≈112 teeth) after an hour and
    // kept it all night
    let night = Night::load(Night::EVENING);
    let mut pe = PeriodicErrorEstimator::new(None);
    let mut accepted = Vec::new();
    for &(time, px) in &night.frames {
        let context = Night::context(time, hour_angle);
        pe.observe(
            time,
            px,
            &context,
            true,
            night.seeing_px2,
            0.01 * night.seeing_px2,
            1e-10 * night.seeing_px2,
            1.0,
        );
        if let Some(p) = pe.period_seconds() {
            accepted.push(p);
            assert!(
                !(600.0..=900.0).contains(&p),
                "the wobble is no periodic error ({:.0} min: {})",
                time / 60.0,
                pe.describe()
            );
            if let Some(m) = pe.model_for_storage(epoch()) {
                assert!(!(600.0..=900.0).contains(&m.period_seconds));
            }
        }
    }

    let notes = pe.take_notes();
    println!("{}", notes.join("\n"));
    println!(
        "at the end: {}, too small to predict: {}",
        pe.describe(),
        pe.is_negligible()
    );
    assert!(
        accepted.is_empty(),
        "no period of that night passes the stability test, not even the weak worm"
    );
    assert_eq!(pe.period_seconds(), None);
    let rejections: Vec<&String> = notes
        .iter()
        .filter(|n| n.contains("not stable, not taken"))
        .collect();
    assert!(
        !rejections.is_empty(),
        "candidates were looked at and rejected"
    );
    for note in rejections {
        // only periods in the range, each once
        let periods = rejected_periods(note);
        assert!(!periods.is_empty(), "{note}");
        assert!(
            periods
                .iter()
                .all(|&v| (MIN_PERIOD_SECONDS..=MAX_PERIOD_SECONDS).contains(&v)),
            "{note}"
        );
        for (i, v) in periods.iter().enumerate() {
            assert!(!periods[..i].contains(v), "{note}");
        }
    }
}

// the C# `Regex.Matches(note, @"(\d+\.\d) s \(")`
fn rejected_periods(note: &str) -> Vec<f64> {
    let bytes = note.as_bytes();
    let mut periods = Vec::new();
    let mut from = 0;
    while let Some(found) = note[from..].find(" s (") {
        let at = from + found;
        from = at + 1;
        if at < 3 || !bytes[at - 1].is_ascii_digit() || bytes[at - 2] != b'.' {
            continue;
        }
        let mut start = at - 2;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        if start == at - 2 {
            continue;
        }
        periods.push(note[start..at].parse().expect("a period"));
    }
    periods
}

#[test]
fn the_users_night_takes_no_wobble_for_a_worm_false() {
    the_users_night_takes_no_wobble_for_a_worm(false);
}

#[test]
fn the_users_night_takes_no_wobble_for_a_worm_true() {
    the_users_night_takes_no_wobble_for_a_worm(true);
}

#[test]
fn the_users_night_with_the_tooth_count_is_too_small_to_predict() {
    let night = Night::load(Night::EVENING);
    let mut pe = PeriodicErrorEstimator::new(Some(180));
    let mut last_hour_negligible = true;
    let end = night.frames[night.frames.len() - 1].0;
    for &(time, px) in &night.frames {
        pe.observe(
            time,
            px,
            &Night::context(time, true),
            true,
            night.seeing_px2,
            0.01 * night.seeing_px2,
            1e-10 * night.seeing_px2,
            1.0,
        );
        assert!(
            !pe.is_stable(),
            "the fit changes from one worm turn to the next ({:.0} min: {})",
            time / 60.0,
            pe.describe()
        );
        assert!(pe.model_for_storage(epoch()).is_none(), "not stable");

        if time > end - 3600.0 {
            last_hour_negligible &= pe.is_negligible();
        }
    }

    println!("{}", pe.take_notes().join("\n"));
    println!("at the end: {}, size {:.3}", pe.describe(), pe.size_ratio());
    approx(pe.period_seconds().expect("a period"), 478.69, 0.01, "");
    assert!(pe.is_negligible());
    assert!(last_hour_negligible, "it stays too small to predict");
}

#[test]
fn a_wobble_that_changes_amplitude_and_phase_is_no_periodic_error() {
    // worm-free: a ~720 s component whose amplitude and phase change every 15 min, over a red
    // wander and the seeing
    let mut motion = Motion::new(5);
    motion.terms.push(wobble(720.0, 1.2, 900.0, 1005));
    let mut pe = PeriodicErrorEstimator::new(None);
    let (context, seeing2) = (motion.context, motion.seeing_px * motion.seeing_px);
    for (time, px) in motion.frames(180.0) {
        pe.observe(time, px, &context, true, seeing2, 1e-4, 1e-10, 1.0);
        assert_eq!(
            pe.period_seconds(),
            None,
            "no stable period at {:.0} min ({})",
            time / 60.0,
            pe.describe()
        );
    }

    let notes = pe.take_notes();
    println!("{}", notes.join("\n"));
    assert!(notes.iter().any(|n| n.contains("not stable, not taken")));
}

#[test]
fn a_weak_worm_is_found_under_a_stronger_wobble() {
    // like the user's night, but the worm (2″ on the sky, 478.7 s) stationary and large enough
    // to predict, under a wobble of 1.2 px RMS against its 0.94 px: it takes over two hours to
    // tell apart from the wobble's leakage
    let mut motion = Motion::new(7);
    motion.terms.push(Box::new(|t| {
        2.0 / 1.5 * (2.0 * PI * t / 478.69 + 0.7).sin()
    }));
    motion.terms.push(wobble(720.0, 1.2, 900.0, 1007));
    let mut pe = PeriodicErrorEstimator::new(None);
    let mut found = None;
    let (context, seeing2) = (motion.context, motion.seeing_px * motion.seeing_px);
    for (time, px) in motion.frames(180.0) {
        pe.observe(time, px, &context, true, seeing2, 1e-4, 1e-10, 1.0);
        if let Some(p) = pe.period_seconds() {
            approx(
                p,
                478.7,
                0.02 * 478.7,
                &format!("only the worm ({:.0} min: {})", time / 60.0, pe.describe()),
            );
            found.get_or_insert(time);
        }
    }

    println!("{}", pe.take_notes().join("\n"));
    println!(
        "found after {:?} min; at the end: {}",
        found.map(|f| f / 60.0),
        pe.describe()
    );
    assert!(found.is_some());
    assert!(pe.period_seconds().is_some());
    assert!(matches!(pe.teeth(), None | Some(180)));
}

#[test]
fn a_transient_taken_first_gives_way_to_the_worm() {
    // the first 40 minutes are dominated by a strong 300 s oscillation that then dies away:
    // taken after five of its cycles, the worm (478.7 s, there all along) takes over once it fades
    let mut motion = Motion::new(9);
    motion
        .terms
        .push(Box::new(|t| 2.0 * (2.0 * PI * t / 478.69 + 1.1).sin()));
    motion.terms.push(Box::new(|t| {
        6.0 * ((3000.0 - t) / 600.0).clamp(0.0, 1.0) * (2.0 * PI * t / 300.0 + 0.3).sin()
    }));
    let mut pe = PeriodicErrorEstimator::new(None);
    let mut transient_taken = false;
    let (context, seeing2) = (motion.context, motion.seeing_px * motion.seeing_px);
    for (time, px) in motion.frames(150.0) {
        pe.observe(time, px, &context, true, seeing2, 1e-4, 1e-10, 1.0);
        transient_taken |= pe
            .period_seconds()
            .is_some_and(|p| (p - 300.0).abs() < 15.0);
    }

    let notes = pe.take_notes();
    println!("{}", notes.join("\n"));
    assert!(transient_taken, "the transient looked stable at first");
    approx(
        pe.period_seconds().expect("a period"),
        478.7,
        0.01 * 478.7,
        "",
    );
    assert!(
        notes
            .iter()
            .any(|n| n.contains("no longer stable") || n.contains("replaced by"))
    );
}

#[test]
fn a_stronger_stable_period_replaces_a_stored_one() {
    // a curve of 700 s from an earlier night (a real but small periodic error there); the worm is
    // much stronger
    let worm = Worm {
        fundamental: 6.0,
        second: 1.0,
        third: 0.3,
        ..Worm::teeth(180)
    };
    let old = PeriodicErrorModel {
        teeth: None,
        period_seconds: 700.0,
        sin: vec![0.5, 0.0, 0.0],
        cos: vec![0.0, 0.0, 0.0],
        cycles: 8.0,
        learned_at: epoch(),
    };
    let mut pe = PeriodicErrorEstimator::new(None);
    assert!(pe.restore(&old));
    let mut sky = Sky::new(worm);
    sky.extra = Some(Box::new(|t| 0.3 * (2.0 * PI * t / 700.0).sin()));
    sky.run(&mut pe, 50.0, 1.0);
    let notes = pe.take_notes();
    println!("{}", notes.join("\n"));
    approx(
        pe.period_seconds().expect("a period"),
        worm.period_s(),
        0.01 * worm.period_s(),
        "",
    );
    assert!(
        notes
            .iter()
            .any(|n| n.contains("replaced by") || n.contains("700.0 s no longer stable"))
    );
    assert!(
        !notes.iter().any(|n| n.contains("fitted: period 6")),
        "the held period is not refined into another one"
    );
    assert_eq!(
        pe.take_discarded_period(),
        Some(700.0),
        "a stored model with the old period is to be discarded"
    );
}

fn a_stored_worm_survives_a_poor_night(teeth_setting: i32) {
    // a curve with its tooth count from a good night, restored (with the tooth count set, or in
    // detect mode) on the user's night, where the worm is too weak to confirm under the wobble
    // and the wander: taken back, not applied, but the period, the tooth count and the stored
    // curve stay
    let model = good_model();
    let night = Night::load(Night::EVENING);
    let mut pe = PeriodicErrorEstimator::new(Some(teeth_setting));
    assert!(pe.restore(&model));
    for &(time, px) in &night.frames {
        pe.observe(
            time,
            px,
            &Night::context(time, true),
            true,
            night.seeing_px2,
            0.01 * night.seeing_px2,
            1e-10 * night.seeing_px2,
            1.0,
        );
        assert_eq!(
            pe.take_discarded_period(),
            None,
            "a known tooth count is never discarded ({:.0} min: {})",
            time / 60.0,
            pe.describe()
        );
        assert_eq!(pe.teeth(), Some(180));
    }

    let notes = pe.take_notes();
    println!("{}", notes.join("\n"));
    approx(pe.period_seconds().expect("a period"), 478.69, 0.01, "");
    assert!(!pe.is_stable(), "the night does not confirm the curve");
    assert!(notes.iter().any(|n| n.contains("curve no longer stable")));
    assert!(
        pe.model_for_storage(epoch()).is_none(),
        "stored again only once the data confirm it"
    );
}

#[test]
fn a_stored_worm_survives_a_poor_night_0() {
    a_stored_worm_survives_a_poor_night(0);
}

#[test]
fn a_stored_worm_survives_a_poor_night_180() {
    a_stored_worm_survives_a_poor_night(180);
}

#[test]
fn a_stored_period_too_weak_on_a_poor_night_keeps_its_stored_curve() {
    // a detected period without a tooth count, restored on the user's night: dropped, since the
    // night cannot confirm it, but nothing contradicts it and no other period is found, so its
    // stored curve stays
    let model = PeriodicErrorModel {
        teeth: None,
        period_seconds: 478.7,
        ..good_model()
    };
    let night = Night::load(Night::EVENING);
    let mut pe = PeriodicErrorEstimator::new(None);
    assert!(pe.restore(&model));
    for &(time, px) in &night.frames {
        pe.observe(
            time,
            px,
            &Night::context(time, true),
            true,
            night.seeing_px2,
            0.01 * night.seeing_px2,
            1e-10 * night.seeing_px2,
            1.0,
        );
        assert_eq!(
            pe.take_discarded_period(),
            None,
            "{:.0} min: {}",
            time / 60.0,
            pe.describe()
        );
    }

    let notes = pe.take_notes();
    println!("{}", notes.join("\n"));
    assert!(
        notes
            .iter()
            .any(|n| n.contains("478.7 s no longer stable") && n.contains("stored curve is kept"))
    );
}

#[test]
fn a_stored_period_that_does_not_hold_gives_way_to_the_period_found() {
    // a stored 700 s curve on a mount with a worm of 478.7 s and nothing at 700 s: dropped since
    // the data do not confirm it, its stored curve kept until the worm is found, then discarded
    let model = PeriodicErrorModel {
        teeth: None,
        period_seconds: 700.0,
        sin: vec![4.0, 0.0, 0.0],
        cos: vec![0.0, 0.0, 0.0],
        cycles: 8.0,
        learned_at: epoch(),
    };
    let mut sky = Sky::new(Worm::teeth(180));
    let mut pe = PeriodicErrorEstimator::new(None);
    assert!(pe.restore(&model));
    let mut discarded = None;
    let mut dropped = false;
    let mut m = 0;
    while m < 60 && discarded.is_none() {
        sky.run(&mut pe, 1.0, 1.0);
        dropped |= pe.period_seconds().is_none();
        discarded = pe.take_discarded_period();
        if discarded.is_none()
            && let Some(p) = pe.period_seconds()
        {
            assert!(
                (p - 478.7).abs() > 10.0,
                "the stored curve goes once the worm is found"
            );
        }
        m += 1;
    }

    let notes = pe.take_notes();
    println!("{}", notes.join("\n"));
    assert!(dropped);
    assert_eq!(discarded, Some(700.0));
    approx(
        pe.period_seconds().expect("a period"),
        478.7,
        0.01 * 478.7,
        "",
    );
    assert!(
        notes
            .iter()
            .any(|n| n.contains("700.0 s no longer stable") && n.contains("stored curve is kept"))
    );
    assert!(
        notes
            .iter()
            .any(|n| n.contains("700.0 s, dropped earlier, gives way"))
    );
}

#[test]
fn a_period_is_detected_over_guiding_runs_and_kept_over_a_sync() {
    // NINA stops guiding for an autofocus or a filter change every 20-35 min: runs of 20 min,
    // 3 min apart, each at another lock position. The period is found over the runs; a
    // plate-solve sync before the fifth (30′, 90° of worm phase against the hour angle) starts a
    // new stability run instead of reading as a change of the curve
    let mut sky = Sky::new(Worm::teeth(180));
    let mut pe = PeriodicErrorEstimator::new(None);
    let mut found: Option<f64> = None;
    for k in 0..8 {
        if k > 0 {
            sky.pause(&mut pe, 3.0);
        }

        if k == 4 {
            sky.sync(30.0 / 60.0 / 15.0);
        }

        sky.run(&mut pe, 20.0, 1.0);
        if let Some(p) = pe.period_seconds() {
            found.get_or_insert(sky.minutes());
            approx(p, 478.7, 0.01 * 478.7, "");
        } else {
            assert!(
                found.is_none(),
                "a period is kept over the pauses and the sync ({:.0} min)",
                sky.minutes()
            );
        }
    }

    let notes = pe.take_notes();
    println!("{}", notes.join("\n"));
    println!(
        "found at the end of the run at {found:?} min; at the end: {}",
        pe.describe()
    );
    let found = found.expect("a period");
    assert!(
        found < 67.0,
        "five worm turns of data in the first three runs"
    );
    assert!(
        !notes
            .iter()
            .any(|n| n.contains("no longer stable") || n.contains("replaced by"))
    );
    assert_eq!(pe.take_discarded_period(), None);
    assert!(pe.is_significant());
    assert!(
        sky.prediction_rms(&pe) < 0.2 * sky.curve_rms(),
        "the fit caught up with the sync"
    );
}

#[test]
fn guiding_runs_shorter_than_five_worm_turns_add_up() {
    // runs of 25 min with 5 min between them: each alone has only about three turns of an 8″ worm
    let mut sky = Sky::new(Worm::teeth(180));
    let mut pe = PeriodicErrorEstimator::new(None);
    let mut k = 0;
    while k < 3 && pe.period_seconds().is_none() {
        if k > 0 {
            sky.pause(&mut pe, 5.0);
        }

        sky.run(&mut pe, 25.0, 1.0);
        k += 1;
    }

    println!("{}", pe.take_notes().join("\n"));
    let period = pe
        .period_seconds()
        .unwrap_or_else(|| panic!("five turns over the runs ({:.0} min)", sky.minutes()));
    approx(period, 478.7, 0.01 * 478.7, "");
}

#[test]
fn with_the_tooth_count_runs_shorter_than_two_turns_add_up() {
    // runs of 6 min (three quarters of a worm turn) with 2 min between them: the curve counts once
    // the runs together hold two turns that agree; the progress is what the stability run has,
    // and a sync starts it over
    let mut sky = Sky::new(Worm::teeth(180));
    let mut pe = PeriodicErrorEstimator::new(Some(180));
    sky.run(&mut pe, 6.0, 1.0);
    let first = pe.progress();
    assert!(
        (0.3..=0.45).contains(&first),
        "6 of the 16 min of the stability test: {first}"
    );
    sky.pause(&mut pe, 2.0);
    sky.run(&mut pe, 6.0, 1.0);
    assert!(
        pe.progress() > first + 0.3,
        "the second run adds to the first"
    );
    assert!(!pe.is_significant());
    sky.pause(&mut pe, 2.0);
    sky.run(&mut pe, 6.0, 1.0);
    assert!(
        pe.is_significant(),
        "two turns over three runs: {}",
        pe.describe()
    );

    let mut synced = Sky::new(Worm::teeth(180));
    let mut other = PeriodicErrorEstimator::new(Some(180));
    synced.run(&mut other, 6.0, 1.0);
    synced.pause(&mut other, 2.0);
    synced.sync(0.05);
    synced.run(&mut other, 3.0, 1.0);
    assert!(
        other.progress() < 0.25,
        "the sync started a new stability run"
    );
}

#[test]
fn a_gap_in_the_data_is_no_part_of_a_cycle() {
    // 10 min of data, 25 min without a frame (the star lost), then more: two worm turns of data
    // (16 min) are two parts of the stability test
    let mut sky = Sky::new(Worm::teeth(180));
    let mut pe = PeriodicErrorEstimator::new(Some(180));
    sky.run(&mut pe, 10.0, 1.0);
    sky.gap(25.0);
    sky.run(&mut pe, 8.0, 1.0);
    println!("{}", pe.take_notes().join("\n"));
    assert!(pe.is_significant(), "18 min of data: {}", pe.describe());
}

#[test]
fn half_second_frames_detect_a_long_worm_period() {
    // 100 teeth (862 s): five turns take 72 min, 8600 frames of 0.5 s, more than the samples
    // kept. Frames closer than 1.2 s are averaged into one, so that the samples hold two hours
    let mut sky = Sky::new(Worm::teeth(100));
    sky.frame_seconds = 0.5;
    let mut pe = PeriodicErrorEstimator::new(None);
    sky.run(&mut pe, 90.0, 1.0);
    println!("{}", pe.take_notes().join("\n"));
    approx(
        pe.period_seconds().expect("a period"),
        861.6,
        0.01 * 861.6,
        "",
    );
    assert!(pe.is_significant());
    assert!(sky.prediction_rms(&pe) < 0.2 * sky.curve_rms());
}

#[test]
fn a_cloud_does_not_make_the_curve_too_small() {
    // a 3″ worm, 2.5 s frames, seeing σ 0.25 px: its steepest change between frames is about a
    // third of the seeing σ, twice the limit. Under a cloud the frames are trusted less
    // (measurement uncertainty, variance ×20), but the seeing is no worse
    let mut sky = Sky::new(Worm {
        fundamental: 3.0,
        second: 0.8,
        third: 0.3,
        ..Worm::teeth(180)
    });
    let mut pe = PeriodicErrorEstimator::new(Some(180));
    sky.run(&mut pe, 30.0, 1.0);
    let clear = pe.size_ratio();
    println!("clear: {}, size {clear:.3}", pe.describe());
    assert!(!pe.is_negligible());
    for _ in 0..15 {
        sky.run(&mut pe, 1.0, 20.0);
        assert!(
            !pe.is_negligible(),
            "under the cloud ({:.0} min: size {:.3})",
            sky.minutes(),
            pe.size_ratio()
        );
    }

    sky.run(&mut pe, 10.0, 1.0);
    assert!(!pe.is_negligible());
    approx(pe.size_ratio(), clear, 0.3 * clear, "");
}

#[test]
fn the_detection_is_spread_over_the_frames() {
    // the user's night in detect mode: a search every minute, five candidates each on up to 4353
    // samples; one step per frame, the heaviest a stability test on the whole night
    let night = Night::load(Night::EVENING);
    let mut pe = PeriodicErrorEstimator::new(None);
    let (mut worst, mut total) = (0_i64, 0_i64);
    let mut slowest = 0.0_f64;
    for &(time, px) in &night.frames {
        let before = PeriodicErrorEstimator::evaluations();
        let watch = std::time::Instant::now();
        pe.observe(
            time,
            px,
            &Night::context(time, true),
            true,
            night.seeing_px2,
            0.01 * night.seeing_px2,
            1e-10 * night.seeing_px2,
            1.0,
        );
        slowest = slowest.max(watch.elapsed().as_secs_f64() * 1000.0);
        let used = PeriodicErrorEstimator::evaluations() - before;
        worst = worst.max(used);
        total += used;
    }

    println!("evaluations: worst frame {worst}, all frames {total}; slowest frame {slowest:.1} ms");
    assert!(worst < 1_000_000);
    assert!(total > 50 * worst, "the work is spread over the frames");
}

/// A worm curve in RA-axis arcsec: fundamental and two harmonics (the period follows the teeth
/// unless given).
#[derive(Debug, Clone, Copy)]
struct Worm {
    teeth: i32,
    period_seconds: f64,
    fundamental: f64,
    second: f64,
    third: f64,
}

impl Worm {
    fn teeth(teeth: i32) -> Self {
        Self {
            teeth,
            period_seconds: 0.0,
            fundamental: 8.0,
            second: 2.5,
            third: 1.0,
        }
    }

    fn with_period(seconds: f64) -> Self {
        Self {
            period_seconds: seconds,
            ..Self::teeth(0)
        }
    }

    // C# `Period`
    fn period_s(&self) -> f64 {
        if self.period_seconds > 0.0 {
            self.period_seconds
        } else {
            DAY_SECONDS / f64::from(self.teeth)
        }
    }

    // against the axis angle in tracking seconds, like the estimator
    fn at(&self, axis_seconds: f64) -> f64 {
        let phase = 2.0 * PI * axis_seconds / self.period_s();
        self.fundamental * (phase + 0.4).sin()
            + self.second * (2.0 * phase + 1.3).sin()
            + self.third * (3.0 * phase + 2.2).sin()
    }
}

/// The open-loop RA motion on the guide camera (px), frames every 2.5 s, as guiding runs.
struct Sky {
    worm: Worm,
    rng: DotnetRandom,
    time: f64,
    wander: f64,
    level: f64,
    sync_hours: f64,
    start_hours: f64,
    declination_deg: f64,
    pixel_scale: f64,
    seeing_px: f64,
    frame_seconds: f64,
    side: PierSide,
    with_axis: bool,
    /// Another motion in px against the time, e.g. a second periodic error.
    extra: Option<Box<dyn Fn(f64) -> f64>>,
}

impl Sky {
    fn new(worm: Worm) -> Self {
        Self {
            worm,
            rng: DotnetRandom::new(3),
            time: 0.0,
            wander: 0.0,
            level: 0.0,
            sync_hours: 0.0,
            start_hours: -1.0,
            declination_deg: 20.0,
            pixel_scale: 1.5,
            seeing_px: 0.25,
            frame_seconds: 2.5,
            side: PierSide::East,
            with_axis: true,
            extra: None,
        }
    }

    fn minutes(&self) -> f64 {
        self.time / 60.0
    }

    fn cos(&self) -> f64 {
        (self.declination_deg * PI / 180.0).cos()
    }

    /// `noise_factor`: the extra measurement noise of the frames (C# default 1).
    fn run(&mut self, pe: &mut PeriodicErrorEstimator, minutes: f64, noise_factor: f64) {
        let end = self.time + minutes * 60.0;
        while self.time < end {
            self.wander += 0.01 * (self.frame_seconds / 2.5).sqrt() * self.gauss();
            let time = self.time;
            let truth = self
                .worm
                .at(self.axis_hours(time) * SECONDS_PER_SIDEREAL_HOUR)
                * self.cos()
                / self.pixel_scale
                + 0.002 * time
                + self.wander
                + self.level
                + self.extra.as_ref().map_or(0.0, |e| e(time));
            let measured = truth + self.seeing_px * self.gauss();
            pe.observe(
                time,
                measured,
                &self.context(time),
                true,
                self.seeing_px * self.seeing_px,
                1e-4,
                1e-10,
                noise_factor,
            );
            self.time += self.frame_seconds;
        }
    }

    /// Guiding stops for this long (the mount tracks on), then starts again at another lock
    /// position.
    fn pause(&mut self, pe: &mut PeriodicErrorEstimator, minutes: f64) {
        let end = self.time + minutes * 60.0;
        while self.time < end {
            self.wander += 0.01 * (self.frame_seconds / 2.5).sqrt() * self.gauss();
            self.time += self.frame_seconds;
        }

        self.level += 3.0 * self.gauss();
        pe.start_segment();
    }

    /// No frames for this long, guiding goes on (the star lost behind a cloud).
    fn gap(&mut self, minutes: f64) {
        let end = self.time + minutes * 60.0;
        while self.time < end {
            self.wander += 0.01 * (self.frame_seconds / 2.5).sqrt() * self.gauss();
            self.time += self.frame_seconds;
        }
    }

    /// A plate-solve sync: the reported RA moves by this much (hours), the axis does not.
    fn sync(&mut self, hours: f64) {
        self.sync_hours -= hours;
    }

    /// RMS of the predicted curve against the true one over one worm cycle from now (px, both
    /// centred).
    fn prediction_rms(&self, pe: &PeriodicErrorEstimator) -> f64 {
        let mut diff = Vec::new();
        let mut t = self.time;
        while t < self.time + self.worm.period_s() {
            let truth = self.worm.at(self.axis_hours(t) * SECONDS_PER_SIDEREAL_HOUR) * self.cos()
                / self.pixel_scale;
            diff.push(pe.predict_px(t, &self.context(t)) - truth);
            t += 5.0;
        }

        population_sigma(&diff)
    }

    fn curve_rms(&self) -> f64 {
        let mut v = Vec::new();
        let mut t = self.time;
        while t < self.time + self.worm.period_s() {
            v.push(
                self.worm.at(self.axis_hours(t) * SECONDS_PER_SIDEREAL_HOUR) * self.cos()
                    / self.pixel_scale,
            );
            t += 5.0;
        }

        population_sigma(&v)
    }

    // the true RA axis angle (the worm follows it)
    fn axis_hours(&self, t: f64) -> f64 {
        self.start_hours
            + t / SECONDS_PER_SIDEREAL_HOUR
            + if self.side == PierSide::West {
                12.0
            } else {
                0.0
            }
    }

    fn context(&self, t: f64) -> PeriodicErrorContext {
        PeriodicErrorContext {
            axis_hours: self.with_axis.then(|| self.axis_hours(t) + self.sync_hours),
            declination_deg: Some(self.declination_deg),
            pixel_scale: self.pixel_scale,
            pier_side: if self.with_axis {
                self.side
            } else {
                PierSide::Unknown
            },
        }
    }

    fn gauss(&mut self) -> f64 {
        gauss(&mut self.rng)
    }
}

fn population_sigma(values: &[f64]) -> f64 {
    let mut sum = 0.0;
    for v in values {
        sum += v;
    }
    let mean = sum / values.len() as f64;
    let mut squares = 0.0;
    for v in values {
        squares += (v - mean) * (v - mean);
    }
    (squares / values.len() as f64).sqrt()
}

fn gauss(rng: &mut DotnetRandom) -> f64 {
    let u1 = 1.0 - rng.next_double();
    let u2 = rng.next_double();
    (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
}

type Term = Box<dyn FnMut(f64) -> f64>;

// A wobble of the mount, no mechanical periodic error: a motion (px) of about the given period
// whose amplitude and phase wander at random, coherent for about `coherence_seconds`, with this
// RMS amplitude.
fn wobble(period: f64, amplitude: f64, coherence_seconds: f64, seed: i32) -> Term {
    const STEP: f64 = 10.0;
    let mut rng = DotnetRandom::new(seed);
    let rho = (-STEP / coherence_seconds).exp();
    let kick = amplitude * ((1.0 - rho * rho) / 2.0).sqrt();
    let mut re = vec![amplitude];
    let mut im = vec![0.0];
    Box::new(move |t| {
        #[allow(clippy::cast_sign_loss, reason = "sample elapsed time is nonnegative")]
        let n = (t / STEP) as usize;
        while re.len() < n + 2 {
            let r = rho * re[re.len() - 1] + kick * gauss(&mut rng);
            re.push(r);
            let i = rho * im[im.len() - 1] + kick * gauss(&mut rng);
            im.push(i);
        }

        let w = t / STEP - n as f64;
        let zr = re[n] + w * (re[n + 1] - re[n]);
        let zi = im[n] + w * (im[n + 1] - im[n]);
        let phase = 2.0 * PI * t / period;
        zr * phase.cos() - zi * phase.sin()
    })
}

/// An open-loop RA motion in guide px from terms against the time, a red wander and the seeing;
/// frames every 2.5 s, no mount information.
struct Motion {
    rng: DotnetRandom,
    terms: Vec<Term>,
    seeing_px: f64,
    /// Random walk per frame (px).
    wander_px: f64,
    context: PeriodicErrorContext,
}

impl Motion {
    fn new(seed: i32) -> Self {
        Self {
            rng: DotnetRandom::new(seed),
            terms: Vec::new(),
            seeing_px: 0.2,
            wander_px: 0.02,
            context: PeriodicErrorContext {
                axis_hours: None,
                declination_deg: Some(20.0),
                pixel_scale: 1.5,
                pier_side: PierSide::Unknown,
            },
        }
    }

    // the C# iterator, consumed lazily: each frame's terms are evaluated when it is taken
    fn frames(&mut self, minutes: f64) -> impl Iterator<Item = (f64, f64)> + '_ {
        let mut wander = 0.0;
        let mut t = 0.0;
        std::iter::from_fn(move || {
            if t >= minutes * 60.0 {
                return None;
            }
            wander += self.wander_px * gauss(&mut self.rng);
            let mut sum = 0.0;
            for term in &mut self.terms {
                sum += term(t);
            }
            let frame = (t, sum + wander + self.seeing_px * gauss(&mut self.rng));
            t += 2.5;
            Some(frame)
        })
    }
}

/// The open-loop RA motion of a real night, rebuilt from its guide log (tests/data/*.csv).
/// Camera px = sky, 3.11″/px, Dec 56.8, 2 s exposures (~2.35 s apart).
struct Night {
    frames: Vec<(f64, f64)>,
    seeing_px2: f64,
}

impl Night {
    const EVENING: &'static str = "periodic-error-night-2026-09-26.csv";
    const LATE: &'static str = "periodic-error-night-2026-09-26-late.csv";

    fn load(file: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("data")
            .join(file);
        let text = std::fs::read_to_string(path).expect("the night file");
        let frames: Vec<(f64, f64)> = text
            .lines()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| l.chars().next().is_some_and(|c| c.is_ascii_digit()))
            .map(|l| {
                let p: Vec<&str> = l.split(',').collect();
                (
                    p[0].trim().parse().expect("a time"),
                    p[1].trim().parse().expect("an offset"),
                )
            })
            .collect();

        // the seeing σ from the frame-to-frame differences: median |Δ| = 0.954 σ for white noise
        let mut diffs: Vec<f64> = frames.windows(2).map(|w| (w[1].1 - w[0].1).abs()).collect();
        diffs.sort_by(f64::total_cmp);
        let sigma = diffs[diffs.len() / 2] / 0.954;
        Self {
            frames,
            seeing_px2: sigma * sigma,
        }
    }

    // the time as the only phase reference, or an hour angle that follows it (for storage)
    fn context(time: f64, hour_angle: bool) -> PeriodicErrorContext {
        PeriodicErrorContext {
            axis_hours: hour_angle.then_some(-2.0 + time / SECONDS_PER_SIDEREAL_HOUR),
            declination_deg: Some(56.8),
            pixel_scale: 3.11,
            pier_side: if hour_angle {
                PierSide::East
            } else {
                PierSide::Unknown
            },
        }
    }
}

/// The C# tests that drive the estimator through the `PredictiveAlgorithm`.
mod predictive {
    use std::collections::BTreeMap;

    use ferrosky_guide_engine::algorithms::predictive::{PredictiveAlgorithm, PredictiveNoteKind};
    use ferrosky_guide_engine::algorithms::{GuideAlgorithm, GuideAlgorithmBase};

    use super::*;

    fn params(p: &[(&str, f64)]) -> BTreeMap<String, f64> {
        p.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
    }

    fn at(start: Timestamp, seconds: f64) -> Timestamp {
        start + std::time::Duration::from_secs_f64(seconds)
    }

    #[test]
    fn the_predictive_algorithm_takes_the_tooth_count_over_the_period() {
        let mut algorithm = PredictiveAlgorithm::new(true);
        assert!(algorithm.try_set_param("wormPeriod", 600.0));
        assert_eq!(
            algorithm.periodic_error().expect("RA").period_seconds(),
            Some(600.0)
        );
        assert_eq!(algorithm.try_get_param("wormPeriod"), Some(600.0));
        assert!(
            algorithm
                .settings_summary()
                .contains("Worm period = 600.0 s")
        );
        assert!(!algorithm.try_set_param("wormPeriod", 50.0), "out of range");
        assert_eq!(
            algorithm.periodic_error().expect("RA").period_seconds(),
            None,
            "an invalid period means detect"
        );

        algorithm.change_parameters(Some(&params(&[("wormTeeth", 0.0), ("wormPeriod", 638.3)])));
        assert_eq!(
            algorithm.periodic_error().expect("RA").period_seconds(),
            Some(638.3)
        );
        algorithm.change_parameters(Some(&params(&[
            ("wormTeeth", 144.0),
            ("wormPeriod", 638.3),
        ])));
        assert_eq!(algorithm.periodic_error().expect("RA").teeth(), Some(144));
        assert!(algorithm.settings_summary().contains("Worm teeth = 144"));
        algorithm.change_parameters(Some(&BTreeMap::new()));
        assert_eq!(
            algorithm.periodic_error().expect("RA").period_seconds(),
            None,
            "left out = detect"
        );
    }

    #[test]
    fn the_predictive_algorithm_keeps_the_curve_when_the_same_period_comes_again() {
        // change_parameters gets the tooth count (0) before the period: one at a time that would
        // forget the curve
        let mut algorithm = PredictiveAlgorithm::new(true);
        algorithm.change_parameters(Some(&params(&[("wormTeeth", 0.0), ("wormPeriod", 480.0)])));
        Sky::new(Worm::with_period(480.0)).run(
            algorithm.periodic_error_mut().expect("RA"),
            25.0,
            1.0,
        );
        assert!(algorithm.periodic_error().expect("RA").is_significant());

        algorithm.change_parameters(Some(&params(&[
            ("wormTeeth", 0.0),
            ("wormPeriod", 480.0),
            ("pace", 0.7),
        ])));
        assert!(
            algorithm.periodic_error().expect("RA").is_significant(),
            "the worm did not change"
        );
    }

    #[test]
    fn a_restored_or_forgotten_curve_shows_in_the_state_at_once() {
        let mut ra = PredictiveAlgorithm::new(true);
        assert_eq!(
            ra.state()
                .periodic_error
                .as_ref()
                .expect("RA")
                .period_seconds,
            None
        );
        assert!(ra.restore_periodic_error(&good_model()));
        approx(
            ra.state()
                .periodic_error
                .as_ref()
                .expect("RA")
                .period_seconds
                .expect("a period"),
            DAY_SECONDS / 180.0,
            1e-9,
            "no frame needed",
        );
        assert_eq!(
            ra.state().periodic_error.as_ref().expect("RA").teeth,
            Some(180)
        );
        ra.forget_periodic_error();
        assert_eq!(
            ra.state()
                .periodic_error
                .as_ref()
                .expect("RA")
                .period_seconds,
            None
        );
    }

    fn the_predictive_algorithm_never_predicts_on_the_users_night(teeth: i32) {
        // the night's open-loop motion as measured offsets with no corrections applied
        let night = Night::load(Night::EVENING);
        let mut algorithm = PredictiveAlgorithm::new(true);
        algorithm.try_set_param("wormTeeth", f64::from(teeth));
        algorithm.set_periodic_context(Some(Night::context(0.0, false)));
        let start: Timestamp = "2026-09-26T19:30:00Z".parse().expect("a time");
        let mut notes = Vec::new();
        for &(time, px) in &night.frames {
            algorithm.result_at(px, at(start, time));
            notes.extend(
                algorithm
                    .take_notes()
                    .into_iter()
                    .filter(|n| n.kind == PredictiveNoteKind::PeriodicError)
                    .map(|n| n.message),
            );
            assert!(
                !algorithm.predicting_periodic_error(),
                "nothing to predict ({:.0} min: {})",
                time / 60.0,
                algorithm.periodic_error().expect("RA").describe()
            );
            assert!(
                algorithm
                    .take_periodic_error_model(at(start, time))
                    .is_none()
            );
            if let Some(p) = algorithm.periodic_error().expect("RA").period_seconds()
                && teeth == 0
            {
                assert!(!(600.0..=900.0).contains(&p));
            }
        }

        let state = algorithm.state().periodic_error.clone().expect("RA");
        println!("{}", notes.join("\n"));
        if teeth > 0 {
            assert_eq!(state.phase, PeriodicErrorPhase::Negligible);
            approx(state.period_seconds.expect("a period"), 478.69, 0.01, "");
        } else {
            assert!(matches!(
                state.phase,
                PeriodicErrorPhase::Learning | PeriodicErrorPhase::Negligible
            ));
            assert_eq!(state.teeth, None);
        }
    }

    #[test]
    fn the_predictive_algorithm_never_predicts_on_the_users_night_0() {
        the_predictive_algorithm_never_predicts_on_the_users_night(0);
    }

    #[test]
    fn the_predictive_algorithm_never_predicts_on_the_users_night_180() {
        the_predictive_algorithm_never_predicts_on_the_users_night(180);
    }

    #[test]
    fn the_rest_of_that_night_with_the_tooth_count_set_is_never_ready() {
        // the same night from 22:28, when the tooth count was set to 180 by hand, to the end
        let night = Night::load(Night::LATE);
        let mut algorithm = PredictiveAlgorithm::new(true);
        algorithm.try_set_param("wormTeeth", 180.0);
        let start: Timestamp = "2026-09-26T20:28:00Z".parse().expect("a time");
        let mut notes = Vec::new();
        let mut phases = Vec::new();
        for &(time, px) in &night.frames {
            algorithm.set_periodic_context(Some(Night::context(time, true)));
            algorithm.result_at(px, at(start, time));
            notes.extend(
                algorithm
                    .take_notes()
                    .into_iter()
                    .filter(|n| n.kind == PredictiveNoteKind::PeriodicError)
                    .map(|n| n.message),
            );
            let phase = algorithm.state().periodic_error.as_ref().expect("RA").phase;
            if !phases.contains(&phase) {
                phases.push(phase);
            }
            let pe = algorithm.periodic_error().expect("RA");
            assert!(
                matches!(
                    phase,
                    PeriodicErrorPhase::Learning | PeriodicErrorPhase::Negligible
                ),
                "never ready ({:.0} min: {})",
                time / 60.0,
                pe.describe()
            );
            assert!(
                !pe.is_stable(),
                "the curve changes from one part of the night to the next ({:.0} min: {})",
                time / 60.0,
                pe.describe()
            );
            assert!(
                !algorithm
                    .state()
                    .periodic_error
                    .as_ref()
                    .expect("RA")
                    .stable
            );
            assert!(!algorithm.predicting_periodic_error());
            assert!(
                algorithm
                    .take_periodic_error_model(at(start, time))
                    .is_none()
            );
        }

        println!("{}", notes.join("\n"));
        assert!(notes.iter().any(|n| n.contains("curve not stable")));
        assert!(
            phases.contains(&PeriodicErrorPhase::Negligible),
            "too small to predict most of the time"
        );
        assert_eq!(
            algorithm.state().periodic_error.as_ref().expect("RA").phase,
            PeriodicErrorPhase::Negligible
        );
    }
}
