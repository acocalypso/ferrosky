// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/Phd2GoldenAlgorithmTests.cs

//! Port of `Algorithms/Phd2GoldenAlgorithmTests.cs`: replays sequences recorded from the
//! compiled PHD2 algorithm sources; results must match bit for bit.

mod support;

use std::time::Duration;

use ferrosky_guide_engine::Time;
use ferrosky_guide_engine::algorithms::backlash_compensation::BacklashCompensation;
use ferrosky_guide_engine::algorithms::factory;
use ferrosky_guide_engine::algorithms::{
    BacklashCompensation as _, GuideAlgorithmKind, MoveOptions,
};
use ferrosky_guide_engine::core::GuideAxis;
use support::golden_data::{self, GoldenExt};

fn parse_kind(name: &str) -> GuideAlgorithmKind {
    (-1..=100)
        .filter_map(GuideAlgorithmKind::from_i32)
        .find(|k| k.name() == name)
        .unwrap_or_else(|| panic!("unknown kind {name}"))
}

fn algorithm_matches_phd2(case_name: &str) {
    let c = golden_data::case("algorithms", case_name);
    let kind = parse_kind(&c.s("kind"));
    let axis = if kind == GuideAlgorithmKind::ResistSwitch {
        GuideAxis::Dec
    } else {
        GuideAxis::Ra
    };
    let mut algo = factory::create(kind, axis).expect("supported kind");

    let mut step = 0;
    for op in c["ops"].as_array().expect("ops") {
        match op.s("op").as_str() {
            "setParam" => {
                assert_eq!(
                    algo.try_set_param(&op.s("name"), op.d("value")),
                    op.b("ok"),
                    "{case_name}: setParam {}",
                    op.s("name")
                );
                if let Some(rb) = op.get("readBack") {
                    let v = algo.try_get_param(&op.s("name")).expect("param exists");
                    assert_eq!(
                        v,
                        golden_data::num(rb),
                        "{case_name}: read back of {}",
                        op.s("name")
                    );
                }
            }
            "dithered" => algo.guiding_dithered(op.d("amount")),
            "resumed" => algo.guiding_resumed(),
            "settleDone" => algo.guiding_dither_settle_done(op.b("success")),
            "result" => {
                let out = algo.result(op.d("in"));
                assert_eq!(
                    out,
                    op.d("out"),
                    "{case_name}: step {step} input {}",
                    op.d("in")
                );
                step += 1;
            }
            other => panic!("unknown op {other}"),
        }
    }

    let final_params = c["finalParams"].as_array().expect("finalParams");
    for p in final_params {
        let v = algo.try_get_param(&p.s("name")).expect("param exists");
        assert_eq!(v, p.d("value"), "{case_name}: {}", p.s("name"));
    }

    let names: Vec<String> = final_params.iter().map(|p| p.s("name")).collect();
    assert_eq!(algo.param_names(), names.as_slice(), "{case_name}");
}

#[test]
fn algorithm_matches_phd2_all_cases() {
    let names = golden_data::case_names("algorithms");
    assert_eq!(names.len(), 48);
    for n in &names {
        algorithm_matches_phd2(n);
    }
}

fn backlash_compensation_matches_phd2(case_name: &str) {
    let c = golden_data::case("backlash", case_name);
    let y_rate = c.d("yRate");
    let min_move = c.d("minMove");
    let mut blc = BacklashCompensation::new(c.i("pulse"), c.i("floor"), c.i("ceiling"), true, None);
    let t0: Time = "2026-09-23T22:00:00Z".parse().expect("valid timestamp");

    let mut n: u64 = 0;
    for op in c["ops"].as_array().expect("ops") {
        let now = t0 + Duration::from_secs(2 * n);
        n += 1;
        let opts = |o: &serde_json::Value| MoveOptions(u32::try_from(o.i("opts")).expect("opts"));
        match op.s("op").as_str() {
            "track" => blc.track_results(opts(op), op.d("y"), min_move, y_rate, now),
            "apply" => {
                let mut req = op.i("req");
                blc.apply(opts(op), op.d("y"), &mut req, now);
                assert_eq!(req, op.i("outReq"), "{case_name}: apply at op {n}");
            }
            "reset" => blc.reset_state(),
            _ => {}
        }

        assert_eq!(
            blc.pulse_width_ms(),
            op.i("pulse"),
            "{case_name}: pulse after op {n} ({})",
            op.s("op")
        );
        assert_eq!(blc.floor_ms(), op.i("floor"), "{case_name}");
        assert_eq!(blc.ceiling_ms(), op.i("ceiling"), "{case_name}");
    }
}

#[test]
fn backlash_compensation_matches_phd2_all_cases() {
    let names = golden_data::case_names("backlash");
    assert_eq!(names.len(), 6);
    for n in &names {
        backlash_compensation_matches_phd2(n);
    }
}
