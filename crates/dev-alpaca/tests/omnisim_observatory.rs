// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Integration with an isolated ASCOM Alpaca `OmniSim` instance.

use ferrosky_core::{CancellationToken, kind::DeviceKind};
use ferrosky_dev_alpaca::{AlpacaConfig, AlpacaProvider};
use ferrosky_equipment::{CalibratorState, DeviceManager, ManagerConfig, claims::ClaimConfig};
use std::sync::Arc;

#[tokio::test]
#[ignore = "requires a dedicated ASCOM Alpaca OmniSim configured by FERROSKY_OMNISIM_URL"]
async fn observatory_devices_publish_state_and_accept_controls() {
    let url = std::env::var("FERROSKY_OMNISIM_URL").unwrap();
    let claims = tempfile::tempdir().unwrap();
    let manager = DeviceManager::new(ManagerConfig {
        claims: Some(ClaimConfig::new(claims.path().to_path_buf(), "omnisim")),
        ..ManagerConfig::default()
    });
    manager.register_provider(Arc::new(
        AlpacaProvider::new(&AlpacaConfig {
            discover: false,
            direct: vec![url],
            ..AlpacaConfig::default()
        })
        .unwrap(),
    ));
    let cancel = CancellationToken::new();
    for kind in [
        DeviceKind::Mount,
        DeviceKind::Rotator,
        DeviceKind::Dome,
        DeviceKind::FlatDevice,
        DeviceKind::Switch,
        DeviceKind::Weather,
        DeviceKind::SafetyMonitor,
    ] {
        let candidates = manager.rescan(kind).await.unwrap();
        assert_eq!(candidates.len(), 1, "{kind:?}");
        let result = manager
            .connect(kind, Some(&candidates[0].id), &cancel)
            .await;
        let handle = result.unwrap_or_else(|error| panic!("{kind:?}: {error:?}"));
        match kind {
            DeviceKind::Mount => {
                let snapshot = handle.as_mount().unwrap().state();
                assert!(snapshot.status.unwrap().coordinates.ra.hours().is_finite());
            }
            DeviceKind::Rotator => {
                let rotator = handle.as_rotator().unwrap();
                let current = rotator.state().status.unwrap().position_deg;
                let target = (current + 2.0).rem_euclid(360.0);
                rotator.move_to(target, &cancel).await.unwrap();
                let current = rotator.state().status.unwrap().position_deg;
                assert!((current - target).abs() < 1.0);
            }
            DeviceKind::Dome => {
                let dome = handle.as_dome().unwrap();
                assert!(dome.state().status.unwrap().shutter.is_some());
            }
            DeviceKind::FlatDevice => {
                let panel = handle.as_flat_device().unwrap();
                panel.set_brightness(1).await.unwrap();
                panel.set_light(true).await.unwrap();
                let calibrator = panel.state().status.unwrap().calibrator;
                panel.set_light(false).await.unwrap();
                assert!(matches!(
                    calibrator,
                    Some(CalibratorState::NotReady | CalibratorState::Ready)
                ));
            }
            DeviceKind::Switch => {
                let switch = handle.as_switch().unwrap();
                let channels = switch.state().status.unwrap().channels;
                let channel = channels.iter().find(|channel| channel.writable).unwrap();
                switch
                    .set_channel(&channel.id, channel.value)
                    .await
                    .unwrap();
            }
            DeviceKind::Weather => {
                assert_ne!(
                    handle
                        .as_weather()
                        .unwrap()
                        .state()
                        .status
                        .unwrap()
                        .readings,
                    [] as [ferrosky_equipment::WeatherReading; 0]
                );
            }
            DeviceKind::SafetyMonitor => {
                assert!(
                    handle
                        .as_safety_monitor()
                        .unwrap()
                        .state()
                        .status
                        .unwrap()
                        .safe
                        .is_some()
                );
            }
            _ => unreachable!(),
        }
    }
    manager.shutdown().await;
}
