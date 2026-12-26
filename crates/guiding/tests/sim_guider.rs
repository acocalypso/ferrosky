// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! T59: the simulator guider source guiding an engine scenario in virtual time.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use ferrosky_guiding::internal::internal_guider::InternalGuiderConfig;
use ferrosky_guiding::sim::{SimGuider, SimGuiderConfig};
use ferrosky_guiding::{DitherSpec, Guider, GuiderSource, GuiderState, SettleSpec};
use jiff::Timestamp;

fn guider(dir: &std::path::Path) -> SimGuider {
    let mut base = InternalGuiderConfig::new(dir, "sim-profile");
    base.options.exposure_s = 1.0;
    SimGuider::new(SimGuiderConfig {
        base,
        scenario: Some(SimulatorScenario::good_mount()),
        virtual_clock: Some(Arc::new(VirtualClock::new(None))),
    })
}

const SETTLE: SettleSpec = SettleSpec {
    pixels: 1.5,
    time_s: 5.0,
    timeout_s: 120.0,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guides_a_scenario() {
    let dir = tempfile::tempdir().unwrap();
    let g = guider(dir.path());
    let ct = CancellationToken::new();
    let flow = async {
        g.connect(&ct).await.unwrap();
        assert_eq!(g.source(), GuiderSource::Simulator);
        let st = g.status().borrow().clone();
        assert!(st.connected);
        assert_eq!(st.camera_name.as_deref(), Some("Simulator"));
        assert!(st.pixel_scale_arcsec.is_some());
        assert!(g.simulator().is_some());

        let r = g.start_guiding(false, SETTLE, &ct).await.unwrap();
        assert!(r.success, "{r:?}");
        assert!(g.calibration().is_some());
        assert_eq!(g.status().borrow().state, GuiderState::Guiding);

        let r = g
            .dither(
                DitherSpec {
                    pixels: 3.0,
                    ra_only: false,
                    settle: SETTLE,
                },
                &ct,
            )
            .await
            .unwrap();
        assert!(r.total_frames > 0, "{r:?}");

        let steps = g.steps_after(0, usize::MAX);
        assert!(steps.len() > 3, "{} steps", steps.len());
        // steps carry the engine's (here virtual) time
        let (first, last) = (steps[0].time, steps[steps.len() - 1].time);
        assert!(g.rms_window(first, last).is_some());
        assert!(
            g.rms_window(Timestamp::MIN, first - jiff::SignedDuration::from_secs(1))
                .is_none()
        );
        assert!(!g.pulse_log().is_empty());
        assert!(g.latest_frame().is_some());
        assert!(
            g.advanced()
                .unwrap()
                .advanced_status()
                .window_stats
                .is_some()
        );

        g.stop_guiding().await.unwrap();
        g.disconnect().await.unwrap();
        assert_eq!(g.status().borrow().state, GuiderState::Disconnected);

        // the calibration is kept for the next session
        g.connect(&ct).await.unwrap();
        assert!(g.status().borrow().calibrated);
        g.disconnect().await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(300), flow)
        .await
        .expect("the flow finishes within 5 minutes");
    assert!(dir.path().join("calibrations.json").exists());
}
