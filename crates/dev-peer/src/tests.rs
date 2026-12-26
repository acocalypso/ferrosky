// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Peer devices against a recorded event stream of the leader.

use crate::{MOUNT_ID, PeerGuider, PeerMirror, PeerMount, PeerProvider};
use ferrosky_coord::engine::PeerRef;
use ferrosky_coord::link::{HeartbeatInfo, LinkConfig, PeerLinkHandle};
use ferrosky_core::CancellationToken;
use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, PierSide};
use ferrosky_core::error::{DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::units::Angle;
use ferrosky_equipment::{
    DeviceManager, GuideDirection, ManagerConfig, MountAxis, MountDriver, TrackingMode,
};
use ferrosky_guiding::{
    DitherSpec, Guider, GuiderError, GuiderNotification, GuiderSource, GuiderState, SettleSpec,
};
use ferrosky_proto::{EventFrame, InstanceRole, Timestamp};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn frame(seq: u64, topic: &str, data: Value) -> EventFrame {
    EventFrame {
        seq,
        at: Timestamp(jiff::Timestamp::UNIX_EPOCH),
        topic: topic.to_owned(),
        data,
    }
}

fn mount_status(ra: f64, slewing: bool) -> Value {
    json!({
        "coordinates": { "raDeg": ra, "decDeg": 41.0, "epoch": "j2000" },
        "coordinatesJ2000": { "raDeg": ra, "decDeg": 41.0, "epoch": "j2000" },
        "altDeg": 55.0, "azDeg": 180.0, "siderealTimeDeg": 10.0, "hourAngleDeg": -2.0,
        "pierSide": "west", "slewing": slewing, "tracking": true, "trackingMode": "sidereal",
        "atPark": false, "atHome": false, "pulseGuiding": false,
        "timeToMeridianS": null, "timeToFlipS": null, "site": null, "utc": null,
        "guideRateRaXSidereal": null, "guideRateDecXSidereal": null
    })
}

fn mount_event(seq: u64, ra: f64, slewing: bool) -> EventFrame {
    frame(
        seq,
        "device.state",
        json!({ "kind": "mount", "connected": true, "status": mount_status(ra, slewing) }),
    )
}

fn guider_event(seq: u64, state: &str) -> EventFrame {
    frame(
        seq,
        "guider.state",
        json!({
            "source": "internal", "state": state, "connected": true, "cameraName": "Guide cam",
            "exposureS": 2.0, "pixelScaleArcsec": 1.5, "frameNumber": 12,
            "rms": { "raPx": 0.4, "decPx": 0.3, "totalPx": 0.5, "raArcsec": 0.6,
                     "decArcsec": 0.45, "totalArcsec": 0.75, "peakRaPx": 1.0,
                     "peakDecPx": 0.9, "samples": 30 },
            "settling": false, "settle": null, "lockPosition": null, "star": null,
            "starsUsed": 1, "calibrated": true, "currentJobId": null, "lastError": null,
            "lastAlert": null, "starLost": null, "lastStepSeq": 7, "timing": null
        }),
    )
}

fn target() -> Equatorial {
    Equatorial {
        ra: Angle::from_deg(10.0),
        dec: Angle::from_deg(5.0),
        epoch: Epoch::J2000,
    }
}

#[tokio::test]
async fn mount_status_follows_the_leader_and_goes_stale_on_link_loss() {
    let mirror = PeerMirror::new("rig-a");
    let mut mount = PeerMount::new(mirror.clone());
    mount.connect().await.unwrap();
    // Link still down: connected, but no coordinates and the stale flag.
    assert!(!mount.status().await.unwrap().tracking);
    mirror.set_link_up(true);
    mirror.apply_remote(&mount_event(1, 83.0, false));
    let status = mount.status().await.unwrap();
    assert!((status.coordinates.ra.deg() - 83.0).abs() < 1e-9);
    assert_eq!(status.pier_side, PierSide::West);
    assert!(status.tracking && !status.slewing);
    mirror.apply_remote(&mount_event(2, 90.0, true));
    let status = mount.status().await.unwrap();
    assert!(status.slewing && (status.coordinates.ra.deg() - 90.0).abs() < 1e-9);

    let stale = |properties: Vec<ferrosky_equipment::DeviceProperty>| {
        properties
            .iter()
            .find(|property| property.name == "peer.stale")
            .map(|property| property.value.clone())
    };
    assert_eq!(stale(mount.properties().await.unwrap()), Some(json!(false)));
    mirror.set_link_up(false);
    let status = mount.status().await.unwrap();
    assert!(!status.tracking && !status.slewing);
    assert_eq!(status.pier_side, PierSide::Unknown);
    assert_eq!(stale(mount.properties().await.unwrap()), Some(json!(true)));
    // Other topics and other device kinds are ignored.
    mirror.apply_remote(&frame(
        3,
        "device.state",
        json!({ "kind": "camera", "connected": true, "status": null }),
    ));
    mirror.apply_remote(&frame(4, "job.created", json!({})));
    mirror.set_link_up(true);
    assert!((mount.status().await.unwrap().coordinates.ra.deg() - 90.0).abs() < 1e-9);
}

#[tokio::test]
async fn every_mount_write_is_refused_as_peer_read_only() {
    let mirror = PeerMirror::new("rig-a");
    let mut mount = PeerMount::new(mirror);
    let check = |result: DeviceResult<()>| {
        let error = result.expect_err("a write to the peer mount must fail");
        assert_eq!(error.kind, ErrorKind::PeerReadOnly);
        assert_eq!(
            error.reason.as_ref().map(|r| &*r.id),
            Some("peer-read-only")
        );
        assert_eq!(
            error
                .reason
                .as_ref()
                .and_then(|r| r.args.get("leader"))
                .map(String::as_str),
            Some("rig-a")
        );
    };
    check(mount.slew_to(target()).await);
    check(
        mount
            .slew_to_alt_az(Horizontal {
                alt: Angle::from_deg(40.0),
                az: Angle::from_deg(90.0),
            })
            .await,
    );
    check(mount.abort_slew().await);
    check(mount.sync(target()).await);
    check(mount.park().await);
    check(mount.unpark().await);
    check(mount.set_park_position().await);
    check(mount.find_home().await);
    check(mount.set_tracking(TrackingMode::Stopped).await);
    check(mount.set_pier_side(PierSide::East).await);
    check(
        mount
            .pulse_guide(GuideDirection::North, Duration::from_millis(100))
            .await,
    );
    check(mount.move_axis(MountAxis::Primary, 0.5).await);
    check(mount.set_properties(serde_json::Map::new()).await);
    // Mirrored capabilities offer no action.
    let caps = mount.capabilities().await.unwrap();
    assert!(!caps.can_slew && !caps.can_sync && !caps.can_park && !caps.can_pulse_guide);
}

#[tokio::test]
async fn guider_mirrors_status_and_refuses_writes() {
    let mirror = PeerMirror::new("rig-a");
    let guider = PeerGuider::new(mirror.clone());
    assert_eq!(guider.source(), GuiderSource::Peer);
    let mut notes = guider.notifications();
    let status = guider.status();
    guider.connect(&CancellationToken::new()).await.unwrap();

    mirror.apply_remote(&guider_event(1, "guiding"));
    let mirrored = status.borrow().clone();
    assert_eq!(mirrored.state, GuiderState::Guiding);
    assert_eq!(mirrored.source, GuiderSource::Peer);
    assert!(mirrored.connected && mirrored.calibrated);
    assert_eq!(mirrored.camera_name.as_deref(), Some("Guide cam"));
    assert!((mirrored.rms.expect("rms").total_arcsec - 0.75).abs() < 1e-9);
    assert_eq!(mirrored.rms_samples, 30);
    assert!(matches!(
        notes.try_recv(),
        Ok(GuiderNotification::StateChanged {
            state: GuiderState::Guiding,
            previous: GuiderState::Disconnected
        })
    ));
    // The same state again is not a change.
    mirror.apply_remote(&guider_event(2, "guiding"));
    assert!(notes.try_recv().is_err());

    let ct = CancellationToken::new();
    let dither = guider
        .dither(
            DitherSpec {
                pixels: 3.0,
                ra_only: false,
                settle: SettleSpec::default(),
            },
            &ct,
        )
        .await;
    assert_eq!(dither.unwrap_err(), GuiderError::PeerReadOnly);
    assert_eq!(guider.start_looping().await, Err(GuiderError::PeerReadOnly));
    assert_eq!(guider.stop_looping().await, Err(GuiderError::PeerReadOnly));
    assert_eq!(guider.stop_guiding().await, Err(GuiderError::PeerReadOnly));
    assert_eq!(
        guider.auto_select_star().await,
        Err(GuiderError::PeerReadOnly)
    );
    assert_eq!(
        guider.set_paused(true).await,
        Err(GuiderError::PeerReadOnly)
    );
    assert_eq!(
        guider.clear_calibration().await,
        Err(GuiderError::PeerReadOnly)
    );
    assert!(guider.select_star(1.0, 2.0).await.is_err());
    assert!(
        guider
            .start_guiding(false, SettleSpec::default(), &ct)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn provider_offers_a_read_only_peer_mount() {
    let mirror = PeerMirror::new("rig-a");
    let shutdown = CancellationToken::new();
    let (events, _rx) = tokio::sync::mpsc::channel(8);
    let config = LinkConfig {
        leader: "http://127.0.0.1:9".to_owned(),
        token: "unused".to_owned(),
        heartbeat: Duration::from_secs(60),
        link_lost: Duration::from_secs(180),
        session_id: Uuid::nil(),
        info: Arc::new(HeartbeatInfo::default),
    };
    let me = PeerRef {
        instance: "rig-b".to_owned(),
        id: Uuid::nil(),
        role: InstanceRole::Follower,
    };
    let link = PeerLinkHandle::spawn(config, me, events, shutdown.clone());
    let manager = DeviceManager::new(ManagerConfig {
        poll_interval: Duration::from_millis(10),
        ..ManagerConfig::default()
    });
    manager.register_provider(PeerProvider::new(link, mirror.clone()));
    let found = manager.rescan(DeviceKind::Mount).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, MOUNT_ID);
    assert!(found[0].read_only);
    assert_eq!(manager.rescan(DeviceKind::Camera).await.unwrap().len(), 0);

    let handle = manager
        .connect(DeviceKind::Mount, Some(MOUNT_ID), &CancellationToken::new())
        .await
        .unwrap();
    assert!(handle.descriptor().read_only);
    let mount = manager.mount().expect("mount handle");
    mirror.set_link_up(true);
    mirror.apply_remote(&mount_event(1, 12.0, false));
    // Writes are refused before they reach the driver, parked or not.
    let error = mount
        .slew(target(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::PeerReadOnly);
    assert_eq!(
        mount.sync(target()).await.unwrap_err().kind,
        ErrorKind::PeerReadOnly
    );
    shutdown.cancel();
}
