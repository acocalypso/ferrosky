// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! T59: the direct guider ("Mount Dither") against the dev-sim mount.

use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::kind::DeviceKind;
use ferrosky_dev_sim::{SimConfig, SimProvider};
use ferrosky_equipment::{ActorCtx, DeviceProvider, DisconnectReason, MountHandle, TrackingMode};
use ferrosky_guiding::direct::{DirectGuider, DirectGuiderConfig};
use ferrosky_guiding::{
    DitherSpec, Guider, GuiderError, GuiderNotification, GuiderSource, GuiderState, SettleSpec,
};

async fn mount(p: &SimProvider) -> MountHandle {
    let mut d = p.discover(DeviceKind::Mount).await.unwrap();
    let mut ctx = ActorCtx::new(DeviceKind::Mount, d.remove(0));
    ctx.poll_interval = Duration::from_millis(20);
    let h = p.open(ctx).await.unwrap();
    h.connect(&CancellationToken::new()).await.unwrap();
    let m = h.as_mount().unwrap().clone();
    m.unpark().await.ok();
    m.set_tracking(TrackingMode::Sidereal).await.ok();
    m
}

fn config(m: Option<MountHandle>) -> DirectGuiderConfig {
    DirectGuiderConfig {
        mount: m,
        pixel_size_um: 3.76,
        focal_length_mm: 800.0,
        minimum_dither_pixels: 1.0,
    }
}

fn settle(time_s: f64) -> SettleSpec {
    SettleSpec {
        pixels: 1.5,
        time_s,
        timeout_s: 40.0,
    }
}

#[tokio::test]
async fn dithers_the_mount_by_pulses() {
    let p = SimProvider::new(SimConfig::default());
    let m = mount(&p).await;
    let g = DirectGuider::new(config(Some(m.clone())));
    let ct = CancellationToken::new();
    assert_eq!(g.source(), GuiderSource::Direct);
    g.connect(&ct).await.unwrap();
    assert_eq!(g.status().borrow().state, GuiderState::Stopped);
    g.start_guiding(false, SettleSpec::default(), &ct)
        .await
        .unwrap();
    assert_eq!(g.status().borrow().state, GuiderState::Guiding);

    let mut rx = g.notifications();
    let before = p.world().mount.lock().status().coordinates;
    let started = Instant::now();
    let report = g
        .dither(
            DitherSpec {
                pixels: 3.0,
                ra_only: false,
                settle: settle(0.3),
            },
            &ct,
        )
        .await
        .unwrap();
    assert!(report.success);
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "settle time waited"
    );
    let after = p.world().mount.lock().status().coordinates;
    let moved_arcsec = ((after.ra.deg() - before.ra.deg()) * before.dec.rad().cos())
        .hypot(after.dec.deg() - before.dec.deg())
        * 3600.0;
    // at least the 1 px minimum (0.97″), at most 3σ = 9 px (8.7″) plus tracking noise
    assert!((0.5..12.0).contains(&moved_arcsec), "moved {moved_arcsec}″");

    let mut dithered = false;
    let mut settled = false;
    while let Ok(n) = rx.try_recv() {
        match n {
            GuiderNotification::Dithered { dx, dy } => {
                dithered = true;
                assert!(dx.hypot(dy) >= 1.0 - 1e-9, "minimum dither");
            }
            GuiderNotification::SettleDone(done) => settled = done.success,
            _ => {}
        }
    }
    assert!(dithered && settled);
    assert!(!g.status().borrow().settling);

    // RA only leaves Dec alone
    let before = p.world().mount.lock().status().coordinates;
    g.dither(
        DitherSpec {
            pixels: 3.0,
            ra_only: true,
            settle: settle(0.0),
        },
        &ct,
    )
    .await
    .unwrap();
    let after = p.world().mount.lock().status().coordinates;
    assert!((after.dec.deg() - before.dec.deg()).abs() * 3600.0 < 0.05);

    g.stop_guiding().await.unwrap();
    assert_eq!(g.status().borrow().state, GuiderState::Stopped);
    // no steps, no RMS, no frames
    assert_eq!(g.steps_after(0, 10).len(), 0);
    assert!(g.latest_frame().is_none());
    g.disconnect().await.unwrap();
    assert_eq!(g.status().borrow().state, GuiderState::Disconnected);
}

#[tokio::test]
async fn a_dither_can_be_cancelled() {
    let p = SimProvider::new(SimConfig::default());
    let m = mount(&p).await;
    let g = DirectGuider::new(config(Some(m)));
    let ct = CancellationToken::new();
    g.connect(&ct).await.unwrap();
    let c2 = ct.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        c2.cancel();
    });
    let started = Instant::now();
    let e = g
        .dither(
            DitherSpec {
                pixels: 2.0,
                ra_only: false,
                settle: settle(30.0),
            },
            &ct,
        )
        .await
        .unwrap_err();
    assert_eq!(e, GuiderError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn disconnects_with_the_mount() {
    let p = SimProvider::new(SimConfig::default());
    let m = mount(&p).await;
    let g = DirectGuider::new(config(Some(m.clone())));
    g.connect(&CancellationToken::new()).await.unwrap();
    let mut status = g.status();
    m.disconnect(DisconnectReason::User).await.unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        status.wait_for(|s| s.state == GuiderState::Disconnected),
    )
    .await
    .expect("the guider follows the mount")
    .unwrap();
    // and cannot connect without it
    assert!(g.connect(&CancellationToken::new()).await.is_err());
}
