// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/NightReplayTests.cs

//! Replays a real night (the measured offsets and the corrections that went out) into Predictive
//! on both axes. The filters only estimate, so the replay shows what they learn from that night;
//! it says nothing about guiding with them.

use ferrosky_guide_engine::algorithms::GuideAlgorithm;
use ferrosky_guide_engine::algorithms::predictive::PredictiveAlgorithm;
use ferrosky_guide_engine::core::clock::Time;

#[allow(dead_code, reason = "C# record fields; the replay reads only some")]
struct Row {
    frame: i32,
    time_sec: f64,
    settling: bool,
    dither: bool,
    ra_px: f64,
    dec_px: f64,
    ra_corr_px: f64,
    dec_corr_px: f64,
}

fn load(name: &str) -> Vec<Row> {
    let path = format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') || line.starts_with("frame") {
            continue;
        }

        let f: Vec<&str> = line.split(',').collect();
        let d = |i: usize| f[i].parse::<f64>().unwrap();
        rows.push(Row {
            frame: f[0].parse().unwrap(),
            time_sec: d(1),
            settling: f[2] == "1",
            dither: f[3] == "1",
            ra_px: d(4),
            dec_px: d(5),
            ra_corr_px: d(6),
            dec_corr_px: d(7),
        });
    }

    rows
}

/// `t + TimeSpan.FromSeconds(seconds)` (whole ticks).
#[allow(
    clippy::cast_possible_truncation,
    reason = "C# `(long)(seconds * TicksPerSecond)`"
)]
fn add(t: Time, seconds: f64) -> Time {
    let ticks = (seconds * 10_000_000.0) as i64;
    Time::from_nanosecond(t.as_nanosecond() + i128::from(ticks) * 100).unwrap()
}

fn describe(a: &PredictiveAlgorithm) -> String {
    // the wander ratios of the grid print the same with `Display` as with .NET "G3"
    format!(
        "wander {:>5} gain {:.2} seeing {:.2}″ mount {:.2}″",
        a.state().wander_ratio,
        a.state().gain,
        a.seeing_px() * 3.11,
        a.wander_px() * 3.11
    )
}

mod explicit {
    use super::*;

    /// 2026-09-27, `EQMod` rig, 3.11″/px, 2.5 s exposures; Predictive on both axes until about
    /// frame 650 (diagnostic replay, prints what each axis learns).
    #[test]
    #[ignore = "explicit"]
    fn night_20260927() {
        let rows = load("night-2026-09-27.csv");
        let start: Time = "2026-09-27T17:56:13Z".parse().unwrap();
        let mut ra = PredictiveAlgorithm::new(false);
        let mut dec = PredictiveAlgorithm::new(false);
        ra.guiding_started();
        dec.guiding_started();
        for (i, r) in rows.iter().enumerate() {
            if r.dither {
                ra.guiding_dithered(0.0);
                dec.guiding_dithered(0.0);
            }

            ra.set_settling(r.settling);
            dec.set_settling(r.settling);
            let t = add(start, r.time_sec);
            ra.result_at(r.ra_px, t);
            dec.result_at(r.dec_px, t);
            ra.correction_applied(r.ra_corr_px);
            dec.correction_applied(r.dec_corr_px);
            if i % 60 == 59 || i == rows.len() - 1 {
                let local = add(t, 2.0 * 3600.0).strftime("%H:%M");
                println!(
                    "frame {:>4} {local}  RA {}  |  Dec {}",
                    r.frame,
                    describe(&ra),
                    describe(&dec)
                );
            }
        }
    }
}
