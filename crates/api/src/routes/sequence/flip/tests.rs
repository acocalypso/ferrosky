// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use ferrosky_app::{
    Core, CoreOptions, InstanceIdentity, config::DaemonConfig, jobs::JobStateKind, logging,
    paths::Roots, shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::{
    coords::{Epoch, Equatorial},
    kind::DeviceKind,
    units::Angle,
};
use uuid::Uuid;

fn policy() -> Policy {
    Policy {
        upper_side: Some(PierSide::West),
        earliest_minutes: 5.0,
        latest_minutes: 10.0,
        pause_minutes: 0.0,
        settle: Duration::ZERO,
    }
}

fn hour(minutes: f64) -> f64 {
    minutes * SIDEREAL_DEGREES_PER_MINUTE
}

#[test]
fn items_that_start_with_a_slew_do_not_flip_at_the_old_position() {
    let block = |kinds: &[&str]| Node {
        items: kinds.iter().map(|kind| Node::new(*kind)).collect(),
        ..Node::new("container.deepSkyObject")
    };
    assert!(repositions_mount(&Node::new("plateSolve.center")));
    assert!(repositions_mount(&block(&[
        "mount.slew",
        "imaging.takeExposure"
    ])));
    assert!(!repositions_mount(&block(&[
        "imaging.takeExposure",
        "mount.slew"
    ])));
    assert!(!repositions_mount(&Node::new("autofocus.runAutofocus")));

    let mut skipped = block(&["mount.slew", "imaging.takeExposure"]);
    skipped.items[0].enabled = false;
    assert!(!repositions_mount(&skipped));
}

#[test]
fn reserves_before_the_window_and_flips_only_to_the_calculated_side() {
    let west = PierSide::West;
    assert_eq!(
        policy().action(hour(-2.0), PierSide::East, west, 6.0),
        Action::Continue
    );
    assert_eq!(
        policy().action(hour(-2.0), PierSide::West, west, 15.0),
        Action::Continue
    );
    assert_eq!(
        policy().action(hour(-2.0), PierSide::East, west, 15.0),
        Action::Wait(Duration::from_secs(420))
    );
    assert_eq!(
        policy().action(hour(6.0), PierSide::East, west, 1.0),
        Action::Flip(PierSide::West)
    );
    assert_eq!(
        policy().action(hour(6.0), PierSide::West, west, 1.0),
        Action::Continue
    );
    assert_eq!(
        policy().action(hour(12.0), PierSide::East, west, 1.0),
        Action::Missed
    );
    assert_eq!(
        policy().action(-180.0 + hour(6.0), PierSide::West, west, 1.0),
        Action::Continue
    );
}

#[test]
fn physical_mount_requires_the_window_but_not_the_pier_side() {
    let inputs: Inputs = serde_json::from_value(json!({})).unwrap();
    assert!(inputs.policy(false).is_err());
    assert!(inputs.policy(true).is_ok());
    let window: Inputs = serde_json::from_value(json!({
        "earliestMinutesAfterMeridian": 5,
        "latestMinutesAfterMeridian": 10
    }))
    .unwrap();
    assert_eq!(window.policy(false).unwrap().upper_side, None);
    let invalid: Inputs = serde_json::from_value(json!({
        "target": {"raDeg": 360.0, "decDeg": 0.0},
    }))
    .unwrap();
    assert!(invalid.policy(true).is_err());
}

#[test]
fn the_profile_fills_only_the_limits_the_trigger_leaves_open() {
    let telescope = TelescopeSettings {
        flip_earliest_minutes: Some(4.0),
        flip_latest_minutes: Some(12.0),
        ..TelescopeSettings::default()
    };
    let window = |params: serde_json::Value| {
        let inputs: Inputs = serde_json::from_value(params).unwrap();
        let policy = inputs.with_profile(&telescope).policy(false).unwrap();
        (policy.earliest_minutes, policy.latest_minutes)
    };
    assert_eq!(window(json!({})), (4.0, 12.0));
    assert_eq!(window(json!({"latestMinutesAfterMeridian": 8})), (4.0, 8.0));
}

#[test]
fn a_reversed_pier_side_moves_the_post_transit_side_to_west() {
    let side = |reversed, params: serde_json::Value| {
        let telescope = TelescopeSettings {
            flip_earliest_minutes: Some(4.0),
            flip_latest_minutes: Some(12.0),
            pier_side_reversed: reversed,
            ..TelescopeSettings::default()
        };
        let inputs: Inputs = serde_json::from_value(params).unwrap();
        let policy = inputs.with_profile(&telescope).policy(false).unwrap();
        (policy, policy.upper_side)
    };
    assert_eq!(side(false, json!({})).1, None);
    let (policy, upper) = side(true, json!({}));
    assert_eq!(upper, Some(PierSide::West));
    // A target that is already far west of the meridian needs no flip.
    assert_eq!(
        policy.action(hour(88.0), PierSide::West, PierSide::West, 1.0),
        Action::Continue
    );
    // The trigger's own side wins.
    assert_eq!(
        side(true, json!({"postTransitSide": "east"})).1,
        Some(PierSide::East)
    );
}

#[test]
fn configured_east_side_does_not_flip_a_mount_already_east() {
    let inputs: Inputs = serde_json::from_value(json!({
        "postTransitSide": "east",
        "earliestMinutesAfterMeridian": 5,
        "latestMinutesAfterMeridian": 10,
        "recenter": false
    }))
    .unwrap();
    let explicit = inputs.policy(false).unwrap();
    let upper = explicit.upper_side.unwrap();
    let position = hour(6.0);
    assert_eq!(
        explicit.action(position, PierSide::East, upper, 1.0),
        Action::Continue
    );
    assert_eq!(
        explicit.action(position, PierSide::West, upper, 1.0),
        Action::Flip(PierSide::East)
    );
}

#[test]
fn post_transit_side_is_learned_from_the_pre_transit_pier_side() {
    let mut learned = HashMap::new();
    let side = |hour_angle, current, learned: &mut HashMap<String, PierSide>| {
        post_transit_side(None, "alpaca:mount", "alpaca", hour_angle, current, learned)
    };
    // No observation after transit: the ASCOM convention puts the mount east of the pier.
    assert_eq!(
        side(hour(3.0), PierSide::West, &mut learned),
        PierSide::East
    );
    // Shortly before transit the current side is pre-transit but is not remembered.
    assert_eq!(
        side(hour(-5.0), PierSide::East, &mut learned),
        PierSide::West
    );
    assert!(learned.is_empty());
    // Well before transit the observation is remembered and wins over the convention.
    assert_eq!(
        side(hour(-30.0), PierSide::East, &mut learned),
        PierSide::West
    );
    assert_eq!(
        side(hour(6.0), PierSide::East, &mut learned),
        PierSide::West
    );
    assert_eq!(
        side(hour(6.0), PierSide::West, &mut learned),
        PierSide::West
    );
    // An explicit input overrides learning, but the observation is still recorded.
    assert_eq!(
        post_transit_side(
            Some(PierSide::East),
            "alpaca:mount",
            "alpaca",
            hour(-60.0),
            PierSide::West,
            &mut learned,
        ),
        PierSide::East
    );
    assert_eq!(learned.get("alpaca:mount"), Some(&PierSide::West));
    // The simulator reports the opposite convention.
    assert_eq!(
        post_transit_side(
            None,
            "sim:mount",
            "sim",
            hour(3.0),
            PierSide::East,
            &mut learned
        ),
        PierSide::West
    );
}

#[test]
fn hour_angles_are_normalized_around_the_meridian() {
    assert!((normalized_hour_angle(359.0) + 1.0).abs() < 1e-9);
    assert!((normalized_hour_angle(-181.0) - 179.0).abs() < 1e-9);
    assert!((normalized_hour_angle(45.0) - 45.0).abs() < 1e-9);
}

async fn simulator() -> (tempfile::TempDir, CoreHandle) {
    let data = tempfile::tempdir().unwrap();
    let paths = Roots::under(data.path()).paths("flip-test");
    paths.ensure_dirs().unwrap();
    let mut config = DaemonConfig::default();
    config.api.mdns.enabled = false;
    config.ascom.enabled = false;
    config.paths.claim_runtime_dir = Some(data.path().join("claims"));
    config.sim = Some(json!({"camera": {"width": 320, "height": 240}}));
    config.platesolve = Some(ferrosky_app::config::PlateSolveConfig {
        simulator: true,
        ..Default::default()
    });
    let log = logging::init(&paths, &config.log, false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let mut options = CoreOptions::new(
        config,
        paths,
        log,
        Arc::new(tokens),
        InstanceIdentity {
            name: "flip-test".into(),
            id: Uuid::now_v7(),
            port: 0,
        },
    );
    options.sim = true;
    let core = Core::start(options).await.unwrap();
    for kind in [
        DeviceKind::Camera,
        DeviceKind::Mount,
        DeviceKind::SafetyMonitor,
    ] {
        let job = core.connect_job(kind, None).unwrap();
        let connected = core
            .jobs()
            .wait(job.id, Duration::from_secs(8))
            .await
            .unwrap();
        assert_eq!(connected.state, JobStateKind::Succeeded, "{connected:?}");
    }
    (data, core)
}

/// Point the simulator just past transit on its pre-transit (east) side.
async fn inside_the_window(core: &CoreHandle) -> MountHandle {
    let mount = core.equipment().mount().unwrap();
    mount.unpark().await.unwrap();
    let status = mount.state().status.unwrap();
    let target = Equatorial {
        ra: (status.sidereal_time - Angle::from_deg(1.5)).wrap_0_360(),
        dec: status.site.unwrap().latitude,
        epoch: Epoch::JNow,
    };
    let cancel = CancellationToken::new();
    tokio::time::timeout(Duration::from_secs(35), mount.slew(target, &cancel))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(mount.state().status.unwrap().pier_side, PierSide::West);
    assert!(mount.flip(&cancel).await.unwrap());
    assert_eq!(mount.state().status.unwrap().pier_side, PierSide::East);
    mount
}

fn job_count(core: &CoreHandle, kind: &str) -> usize {
    core.jobs()
        .list(Some(JobStateKind::Succeeded), None)
        .into_iter()
        .filter(|job| job.kind == kind)
        .count()
}

#[tokio::test]
async fn a_dark_frame_inside_the_window_flips_and_recenters_on_the_simulator() {
    let (_data, core) = simulator().await;
    let host = AppHost::new(core.clone());
    let mount = inside_the_window(&core).await;
    let mut dark = Node::new("imaging.takeExposure");
    dark.params.insert("exposureS".into(), json!(0.1));
    dark.params.insert("type".into(), json!("dark"));
    dark.params.insert("save".into(), json!(false));
    let mut trigger = Node::new("trigger.meridianFlip");
    trigger
        .params
        .insert("capture".into(), json!({"exposureS": 0.5}));
    validate(&host, &trigger).unwrap();
    assert!(capture_window_near(&host, &trigger, &dark, Duration::ZERO).unwrap());

    let flipped = tokio::time::timeout(
        Duration::from_secs(120),
        run(&host, &trigger, &dark, &CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(flipped);
    let status = mount.state().status.unwrap();
    assert_eq!(status.pier_side, PierSide::West);
    assert!(status.tracking, "a completed flip keeps tracking on");
    assert_eq!(job_count(&core, "mount.meridianFlip"), 1);
    assert_eq!(job_count(&core, "observatory.center"), 1);

    // On the post-transit side the trigger does nothing further.
    assert!(
        !run(&host, &trigger, &dark, &CancellationToken::new())
            .await
            .unwrap()
    );
    shutdown(&core, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn recenter_can_be_disabled_and_disabled_items_are_not_protected() {
    let (_data, core) = simulator().await;
    let host = AppHost::new(core.clone());
    let mount = inside_the_window(&core).await;
    let mut wait = Node::new("utility.wait");
    wait.params.insert("durationS".into(), json!(1));
    let mut trigger = Node::new("trigger.meridianFlip");
    trigger.params.insert("recenter".into(), json!(false));
    wait.enabled = false;
    assert!(
        !run(&host, &trigger, &wait, &CancellationToken::new())
            .await
            .unwrap()
    );
    assert_eq!(mount.state().status.unwrap().pier_side, PierSide::East);

    // Any enabled item starting inside the open window triggers the flip.
    wait.enabled = true;
    assert!(
        tokio::time::timeout(
            Duration::from_secs(60),
            run(&host, &trigger, &wait, &CancellationToken::new()),
        )
        .await
        .unwrap()
        .unwrap()
    );
    assert_eq!(mount.state().status.unwrap().pier_side, PierSide::West);
    assert_eq!(job_count(&core, "observatory.center"), 0);
    shutdown(&core, Duration::from_secs(3)).await;
}

#[test]
fn a_pause_ends_tracking_before_the_meridian() {
    let pause = Policy {
        pause_minutes: 10.0,
        ..policy()
    };
    let action =
        |minutes, reserved| pause.action(hour(minutes), PierSide::East, PierSide::West, reserved);
    assert_eq!(action(-20.0, 5.0), Action::Continue);
    // The exposure would still run ten minutes before transit.
    assert_eq!(action(-12.0, 5.0), Action::Wait(Duration::from_mins(17)));
    assert_eq!(action(-1.0, 0.0), Action::Wait(Duration::from_secs(360)));
    // Past the meridian it flips as without a pause.
    assert_eq!(action(6.0, 5.0), Action::Flip(PierSide::West));
    assert_eq!(action(12.0, 5.0), Action::Missed);
}

#[tokio::test]
async fn the_simple_flip_pauses_the_mount_and_uses_its_profile_steps() {
    let (_data, core) = simulator().await;
    let profile = core.profiles().active();
    core.profiles()
        .patch_settings(
            profile.id,
            &json!({"telescope": {
                "flipPauseMinutes": 1.0, "flipAutofocus": true, "flipRotateImage": true
            }}),
            None,
        )
        .unwrap();
    let focuser = core.connect_job(DeviceKind::Focuser, None).unwrap();
    core.jobs().wait(focuser.id, Duration::from_secs(8)).await;
    let host = AppHost::new(core.clone());
    let mount = inside_the_window(&core).await;
    let minutes = || {
        normalized_hour_angle(mount.state().status.unwrap().hour_angle.deg())
            / SIDEREAL_DEGREES_PER_MINUTE
    };
    let mut trigger = Node::new("trigger.meridianFlip");
    // The window opens in a few seconds.
    trigger.params.insert(
        "earliestMinutesAfterMeridian".into(),
        json!(minutes() + 0.1),
    );
    trigger
        .params
        .insert("latestMinutesAfterMeridian".into(), json!(30));
    let mut wait = Node::new("utility.wait");
    wait.params.insert("durationS".into(), json!(1));

    let stopped = async {
        // The mount stands still during the pause.
        let mut state = mount.watch();
        while state
            .borrow_and_update()
            .status
            .as_ref()
            .is_none_or(|status| status.tracking)
        {
            state.changed().await.unwrap();
        }
    };
    let cancel = CancellationToken::new();
    let (flipped, ()) = tokio::time::timeout(Duration::from_secs(120), async {
        tokio::join!(run(&host, &trigger, &wait, &cancel), stopped)
    })
    .await
    .unwrap();
    assert!(flipped.unwrap());
    let status = mount.state().status.unwrap();
    assert_eq!(status.pier_side, PierSide::West);
    assert!(status.tracking);
    assert_eq!(core.imaging().rotated_side(), Some(PierSide::West));
    let autofocus = core
        .jobs()
        .list(None, None)
        .into_iter()
        .filter(|job| job.kind.starts_with("autofocus"))
        .count();
    assert_eq!(autofocus, 1);
    shutdown(&core, Duration::from_secs(3)).await;
}
