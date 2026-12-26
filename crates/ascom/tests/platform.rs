// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

#![cfg(windows)]

use std::time::Duration;

use ferrosky_ascom::{Array, ArrayData, ComDevice, ComValue, registered_drivers};
use ferrosky_ascom_model::DeviceType;
use ferrosky_core::error::ErrorKind;
use tokio::time::timeout;

#[tokio::test]
#[ignore = "requires the official Windows ASCOM Platform simulators"]
async fn platform_activation_and_dispatch() {
    timeout(Duration::from_secs(45), async {
        let drivers = tokio::task::spawn_blocking(registered_drivers)
            .await
            .unwrap()
            .unwrap();
        for device_type in DeviceType::ALL {
            let prog_id = format!("ASCOM.Simulator.{}", device_type.name());
            assert!(drivers.iter().any(|driver| {
                driver.device_type == device_type && driver.prog_id.eq_ignore_ascii_case(&prog_id)
            }));
            let device = ComDevice::open(prog_id.clone())
                .await
                .unwrap_or_else(|error| panic!("{prog_id}: {error}"));
            device.shutdown().await.unwrap();
        }

        let device = ComDevice::open("ASCOM.Simulator.FilterWheel".to_owned())
            .await
            .unwrap();
        device.set("Connected", ComValue::Bool(true)).await.unwrap();
        assert_eq!(
            device.get("Connected", Vec::new()).await.unwrap(),
            ComValue::Bool(true)
        );
        let ComValue::Array(Array {
            dimensions,
            data: ArrayData::Strings(names),
        }) = device.get("Names", Vec::new()).await.unwrap()
        else {
            panic!("expected a string array for filter names")
        };
        assert_eq!(dimensions.len(), 1);
        assert_eq!(dimensions[0].len, names.len());
        assert_ne!(names, [] as [String; 0]);
        assert_eq!(
            device
                .call("MissingFerroskyTestMethod", Vec::new())
                .await
                .unwrap_err()
                .kind,
            ErrorKind::NotSupported
        );
        device
            .set("Connected", ComValue::Bool(false))
            .await
            .unwrap();
        device.shutdown().await.unwrap();

        let device = ComDevice::open("ASCOM.Simulator.Switch".to_owned())
            .await
            .unwrap();
        device.set("Connected", ComValue::Bool(true)).await.unwrap();
        assert!(matches!(
            device.call("GetSwitchName", vec![ComValue::Short(0)]).await.unwrap(),
            ComValue::Text(name) if !name.is_empty()
        ));
        device
            .set("Connected", ComValue::Bool(false))
            .await
            .unwrap();
        device.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires the official Windows ASCOM Platform simulators"]
async fn platform_provider_connects_all_equipment_and_acquires_camera_frame() {
    use std::sync::Arc;

    use ferrosky_ascom::AscomProvider;
    use ferrosky_core::{CancellationToken, kind::DeviceKind};
    use ferrosky_equipment::{
        DeviceManager, ExposureRequest, ManagerConfig, SubFrame, claims::ClaimConfig,
    };

    timeout(Duration::from_secs(80), async {
        let claims = tempfile::tempdir().unwrap();
        let manager = DeviceManager::new(ManagerConfig {
            claims: Some(ClaimConfig::new(claims.path().to_path_buf(), "ascom-test")),
            ..ManagerConfig::default()
        });
        manager.register_provider(Arc::new(AscomProvider));
        let cancel = CancellationToken::new();
        for kind in DeviceKind::ALL {
            let Some(device) = DeviceType::for_slot(kind) else {
                continue;
            };
            // Camera and guide camera share one physical ASCOM camera identity.
            if kind == DeviceKind::GuideCamera {
                continue;
            }
            let id = format!("ascom:ascom.simulator.{}", device.alpaca_path());
            let choices = manager.rescan(kind).await.unwrap();
            assert!(
                choices.iter().any(|descriptor| descriptor.id == id),
                "{id} was absent from discovery"
            );
            manager
                .connect(kind, Some(&id), &cancel)
                .await
                .unwrap_or_else(|error| panic!("{id}: {error:?}"));
            assert!(manager.summary(kind).connected);
        }
        let safety = manager.safety_monitor().unwrap();
        assert!(safety.state().status.as_ref().unwrap().safe.is_some());
        let weather = manager.weather().unwrap();
        let state = weather.state();
        let sensors = &state.capabilities.as_ref().unwrap().sensors;
        let readings = &state.status.as_ref().unwrap().readings;
        assert_ne!(sensors.len(), 0);
        assert_eq!(sensors.len(), readings.len());
        assert!(readings.iter().any(|reading| reading.value.is_some()));
        let camera = manager.camera().unwrap();
        let camera_caps = camera.state().capabilities.unwrap();
        let frame = camera
            .expose(
                ExposureRequest {
                    duration: Duration::from_secs_f64(camera_caps.exposure_min_s.max(0.01)),
                    light: true,
                    subframe: Some(SubFrame {
                        x: 0,
                        y: 0,
                        width: 17,
                        height: 13,
                    }),
                },
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(
            (frame.width, frame.height, frame.pixels.len()),
            (17, 13, 221)
        );
        manager.shutdown().await;
        assert!(!manager.summary(DeviceKind::Weather).connected);
        assert!(!manager.summary(DeviceKind::SafetyMonitor).connected);
    })
    .await
    .unwrap();
}
