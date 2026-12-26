// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/PlayModelGuideLogReplay.cs

//! Feeds a real PHD2-format guide log (the Dec offsets and the Dec pulses that went out) into a
//! play model open loop and prints what it learns. The log is not part of the repository: set
//! `PINS_GUIDELOG` to its path.

mod explicit {
    use std::fs;

    use ferrosky_guide_engine::algorithms::i_backlash_compensation::BacklashCompensation as _;
    use ferrosky_guide_engine::algorithms::move_options::MoveOptions;
    use ferrosky_guide_engine::algorithms::play_model_backlash::PlayModelBacklash;
    use ferrosky_guide_engine::core::Time;
    use ferrosky_guide_engine::core::directions::GuideDirection;

    const T: Time = Time::UNIX_EPOCH;

    fn report(play: Option<&PlayModelBacklash>, section: &str, frames: i32) {
        let Some(play) = play else {
            return;
        };
        if frames < 50 {
            return;
        }

        let v = play.values();
        println!(
            "{section}: {frames} frames -> full reversal {:.0} ms ({}), {} reversals, {:.1} take-ups ({} learned), noise σ {:.3} px",
            v.full_reversal_ms,
            v.shape,
            v.reversals,
            v.learned_windows,
            play.learn_count(),
            v.noise_sigma_px
        );
    }

    #[test]
    #[ignore = "explicit"]
    fn print_what_the_log_teaches() {
        let path = std::env::var("PINS_GUIDELOG").unwrap_or_default();
        if path.is_empty() || !std::path::Path::new(&path).is_file() {
            println!("PINS_GUIDELOG not set");
            return;
        }

        let text = fs::read_to_string(&path).unwrap();
        let mut play: Option<PlayModelBacklash> = None;
        let mut y_rate = f64::NAN;
        let mut frames = 0;
        let mut section = String::new();
        for line in text.lines() {
            if line.starts_with("Guiding Begins") {
                report(play.as_ref(), &section, frames);
                line.clone_into(&mut section);
                play = Some(PlayModelBacklash::with_prior(900.0));
                frames = 0;
                continue;
            }

            let Some(model) = play.as_mut() else {
                continue;
            };

            if let Some(i) = line.find("yRate = ") {
                let v = line[i + 8..].split(',').next().unwrap_or_default();
                y_rate = v.trim().parse::<f64>().unwrap() / 1000.0; // px/s -> px/ms
                continue;
            }

            if line.starts_with("INFO: DITHER") || line.starts_with("INFO: SET LOCK") {
                // the lock position jumped: the window measuring a take-up is void
                model.track_results(MoveOptions::RECOVERY_MOVE, 0.0, 0.0, y_rate, T);
                continue;
            }

            let p: Vec<&str> = line.split(',').collect();
            if p.len() < 17 || p[0].parse::<i32>().is_err() {
                continue;
            }
            let Ok(raw_dec) = p[6].trim().parse::<f64>() else {
                continue;
            };

            frames += 1;
            model.track_results(MoveOptions::GUIDE_STEP, raw_dec, 0.0, y_rate, T);
            if let Ok(dec_ms) = p[11].parse::<i32>()
                && dec_ms > 0
            {
                let direction = if p[12] == "S" {
                    GuideDirection::South
                } else {
                    GuideDirection::North
                };
                model.pulse_sent(direction, dec_ms);
            }
        }

        report(play.as_ref(), &section, frames);
    }
}
