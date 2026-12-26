// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! PHD2 client against a real PHD2 (ignored by default).
//!
//! Either launch PHD2: `FERROSKY_PHD2_EXE=<path to phd2>` (optional `FERROSKY_PHD2_INSTANCE`,
//! default 2, so a running instance 1 is left alone), or connect to a running one:
//! `FERROSKY_PHD2_HOST` / `FERROSKY_PHD2_PORT` (event-server port of the instance).
//! `FERROSKY_PHD2_PROFILE` names a PHD2 profile with camera "Simulator" and mount "On-camera".
//!
//! ```sh
//! FERROSKY_PHD2_EXE="C:/Program Files (x86)/PHDGuiding2/phd2.exe" FERROSKY_PHD2_PROFILE=Sim \
//!   cargo test -p ferrosky-guiding --test phd2_live -- --ignored --nocapture
//! ```

use std::path::PathBuf;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_guiding::phd2::{Phd2Guider, Phd2GuiderConfig};
use ferrosky_guiding::{DitherSpec, Guider, GuiderState, SettleSpec};

fn config() -> Option<Phd2GuiderConfig> {
    let profile = std::env::var("FERROSKY_PHD2_PROFILE").ok();
    if let Ok(exe) = std::env::var("FERROSKY_PHD2_EXE") {
        let instance = std::env::var("FERROSKY_PHD2_INSTANCE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(2);
        return Some(Phd2GuiderConfig {
            host: "localhost".into(),
            instance,
            exe_path: Some(PathBuf::from(exe)),
            auto_launch: true,
            profile,
            ..Phd2GuiderConfig::default()
        });
    }
    let host = std::env::var("FERROSKY_PHD2_HOST").ok()?;
    let port = std::env::var("FERROSKY_PHD2_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(4400);
    Some(Phd2GuiderConfig {
        host,
        port,
        instance: 1,
        auto_launch: false,
        profile,
        ..Phd2GuiderConfig::default()
    })
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real PHD2 (FERROSKY_PHD2_EXE or FERROSKY_PHD2_HOST/PORT)"]
async fn live_phd2_guide_and_dither() {
    let Some(cfg) = config() else {
        eprintln!("FERROSKY_PHD2_EXE or FERROSKY_PHD2_HOST not set; skipping");
        return;
    };
    let g = Phd2Guider::new(cfg);
    let res = run(&g).await;
    // Always close (and shut down a launched PHD2), even when the flow failed.
    let closed = g.disconnect().await;
    res.expect("live flow");
    closed.expect("disconnect");
    assert!(!g.launched());
}

async fn run(g: &Phd2Guider) -> Result<(), String> {
    let ct = CancellationToken::new();
    let e = |e: ferrosky_guiding::GuiderError| e.to_string();
    g.connect(&ct).await.map_err(e)?;
    let info = g.connection_info();
    eprintln!(
        "connected: PHD2 {:?}, launched {}, profile {:?}",
        info.version,
        info.launched,
        g.profiles().1
    );
    let st = g.status().borrow().clone();
    eprintln!(
        "camera {:?}, scale {:?}, exposure {:?}",
        st.camera_name, st.pixel_scale_arcsec, st.exposure_s
    );
    if !g
        .client()
        .get_connected()
        .await
        .map_err(|e| e.to_string())?
    {
        return Err("PHD2 equipment did not connect".into());
    }
    g.client()
        .set_exposure(1000)
        .await
        .map_err(|e| e.to_string())?;

    g.start_looping().await.map_err(e)?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    g.auto_select_star().await.map_err(e)?;
    eprintln!("star at {:?}", g.status().borrow().lock_position);

    let settle = SettleSpec {
        pixels: 1.5,
        time_s: 10.0,
        timeout_s: 60.0,
    };
    let report = g.start_guiding(false, settle, &ct).await.map_err(e)?;
    eprintln!("guide settle: {report:?}");
    if g.status().borrow().state != GuiderState::Guiding {
        return Err(format!("not guiding: {:?}", g.status().borrow().state));
    }

    let report = g
        .dither(
            DitherSpec {
                pixels: 3.0,
                ra_only: false,
                settle,
            },
            &ct,
        )
        .await
        .map_err(e)?;
    eprintln!("dither settle: {report:?}");
    let steps = g.steps_after(0, 10_000);
    eprintln!(
        "{} guide steps, rms {:?}, calibration {:?}",
        steps.len(),
        g.status().borrow().rms,
        g.calibration().map(|c| (c.ra_angle_deg, c.dec_angle_deg))
    );
    if steps.is_empty() {
        return Err("no guide steps received".into());
    }

    g.client().stop_capture().await.map_err(|e| e.to_string())?;
    Ok(())
}
