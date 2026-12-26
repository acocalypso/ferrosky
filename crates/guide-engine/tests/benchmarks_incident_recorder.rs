// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Benchmarks/IncidentRecorderBenchmarks.cs

//! Port of `Benchmarks/IncidentRecorderBenchmarks.cs`: what the flight recorder costs while
//! guiding: buffer size and time per frame. `[Explicit]`: run with `--ignored` in release.

mod support;

#[path = "support/incident_recorder_harness.rs"]
mod harness;

mod explicit {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::time::{Duration, Instant};

    use ferrosky_guide_engine::core::IntRect;
    use ferrosky_guide_engine::guiding::{GuiderEvent, GuiderSettings};
    use ferrosky_guide_engine::incidents::IncidentFrameRecord;
    use ferrosky_guide_engine::incidents::recorder::{IncidentFrameInfo, IncidentRecorder};
    use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;

    use super::harness::Harness;

    /// Cost targets of the flight recorder (docs/INCIDENTS.md §6): buffer below 60 MB while
    /// guiding, a few ms per frame (1936×1216, 1 s exposures).
    #[tokio::test]
    #[ignore = "explicit"]
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "statistics of a measurement"
    )]
    async fn cost_of_recording_at_1_s_exposures() {
        let one_second = |s: GuiderSettings| GuiderSettings {
            exposure_ms: 1000.0,
            ..s
        };
        let h = Harness::new(SimulatorScenario::good_mount(), Some(&one_second));
        let peak = Arc::new(AtomicI64::new(0));
        {
            let (peak, guider) = (peak.clone(), h.guider.clone());
            h.set_on_event(move |e| {
                if matches!(e, GuiderEvent::GuideStep(_)) {
                    let bytes = guider
                        .with_incident_recorder(|r| r.buffered_bytes())
                        .unwrap_or(0);
                    peak.fetch_max(bytes, Ordering::SeqCst);
                }
            });
        }
        h.start_guiding();
        h.run_for(Duration::from_mins(8)).await;
        assert_eq!(
            h.incidents().await,
            Vec::<ferrosky_guide_engine::incidents::Incident>::new()
        );

        // the recorder alone on rendered frames (the guide loop does the same per frame)
        let frames: Vec<_> = (0..8)
            .map(|i| {
                Arc::new(h.sim.camera.render(
                    1000.0 + f64::from(i),
                    1000.0,
                    1,
                    IntRect::EMPTY,
                    100_000 + i64::from(i),
                    None,
                    None,
                ))
            })
            .collect();
        let template: IncidentFrameRecord = h
            .last_guiding_record
            .lock()
            .unwrap()
            .clone()
            .expect("no guide frame recorded");
        let info = IncidentFrameInfo {
            pixel_scale: h.guider.pixel_scale(),
            search_region: 15,
            ..IncidentFrameInfo::default()
        };
        let mut times = Vec::new();
        for i in 0..200i64 {
            let record = IncidentFrameRecord {
                frame: 1_000_000 + i,
                time: template
                    .time
                    .checked_add(jiff::SignedDuration::from_secs(i + 1))
                    .unwrap(),
                ..template.clone()
            };
            let frame = frames[(i % 8) as usize].clone();
            let info = info.clone();
            let sw = Instant::now();
            h.guider
                .with_incident_recorder(move |r| r.on_frame(record, &frame, info))
                .unwrap();
            times.push(sw.elapsed().as_secs_f64() * 1000.0);
        }

        let mut steady: Vec<f64> = times[20..].to_vec();
        steady.sort_by(f64::total_cmp);
        let mean = steady.iter().sum::<f64>() / steady.len() as f64;
        let p95 = steady[(steady.len() as f64 * 0.95) as usize];
        let peak = peak.load(Ordering::SeqCst);
        let now = h
            .guider
            .with_incident_recorder(|r| r.buffered_bytes())
            .unwrap_or(0);
        println!(
            "buffer while guiding: peak {:.1} MB, now {:.1} MB; recorder per frame: mean {mean:.2} ms, p95 {p95:.2} ms, context binning {}",
            peak as f64 / 1e6,
            now as f64 / 1e6,
            IncidentRecorder::context_binning(1936, 1216)
        );
        assert!(peak < 60_000_000);
        assert!(mean < 5.0);
    }
}
