// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/EngineFaultsTests.cs

//! Port of `Guiding/EngineFaultsTests.cs`: the rate limit of `EngineFault` events.

mod support;

use ferrosky_guide_engine::core::Time;
use ferrosky_guide_engine::guiding::GuiderEvent;
use ferrosky_guide_engine::guiding::engine_faults::EngineFaults;
use jiff::SignedDuration;

fn t0() -> Time {
    "2026-09-27T22:00:00Z".parse().expect("valid timestamp")
}

fn at(secs: i64) -> Time {
    t0().checked_add(SignedDuration::from_secs(secs))
        .expect("in range")
}

#[derive(Debug)]
struct InvalidOperationException(String);

impl std::fmt::Display for InvalidOperationException {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidOperationException {}

fn ex() -> InvalidOperationException {
    InvalidOperationException("broken".to_owned())
}

#[test]
fn reports_each_source_once_per_interval_and_counts_the_rest() {
    let faults = EngineFaults::new();
    let ex = ex();

    let first = faults.report_error(t0(), "A", &ex).expect("first report");
    let GuiderEvent::EngineFault {
        t,
        source,
        message,
        suppressed,
        ..
    } = &first
    else {
        panic!("not an engine fault");
    };
    assert_eq!(source, "A");
    assert_eq!(message, "InvalidOperationException: broken");
    assert_eq!(*suppressed, 0);
    assert_eq!(*t, t0());

    assert!(faults.report_error(at(10), "A", &ex).is_none());
    assert!(faults.report_error(at(59), "A", &ex).is_none());
    assert!(
        faults.report_error(at(20), "B", &ex).is_some(),
        "sources are limited separately"
    );

    let interval = i64::try_from(EngineFaults::INTERVAL.as_secs()).expect("small");
    let next = faults
        .report_error(at(interval), "A", &ex)
        .expect("after the interval");
    let GuiderEvent::EngineFault { suppressed, .. } = next else {
        panic!("not an engine fault");
    };
    assert_eq!(suppressed, 2);
    assert!(faults.report_error(at(interval + 1), "A", &ex).is_none());
}

#[test]
fn a_report_carries_the_whole_exception_for_the_log() {
    let report = EngineFaults::new()
        .report_error(t0(), "A", &ex())
        .expect("report");
    let GuiderEvent::EngineFault { details, fatal, .. } = report else {
        panic!("not an engine fault");
    };
    let details = details.expect("details");
    assert!(details.contains("InvalidOperationException"));
    assert!(details.contains("broken"));
    assert!(!fatal);
}

#[test]
fn a_clock_that_went_back_does_not_silence_a_source() {
    let faults = EngineFaults::new();
    let ex = ex();
    assert!(faults.report_error(t0(), "A", &ex).is_some());
    assert!(faults.report_error(at(-300), "A", &ex).is_some());
}
