// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Core composition against the simulator: event order, shutdown mid-exposure, jog deadman,
//! slew preemption.

use ferrosky_app::config::{DaemonConfig, LogConfig};
use ferrosky_app::guider::GuiderEvent;
use ferrosky_app::jobs::{JobOutcome, JobSnapshot, JobStateKind};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, Event, FilterSelector, InstanceIdentity, logging, paths::Roots,
    shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_core::coords::Equatorial;
use ferrosky_core::error::DeviceResult;
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::meta::ImageType;
use ferrosky_core::units::Angle;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, EquipmentEvent, FilterWheelCaps,
    FilterWheelDriver, FilterWheelStatus, GuideDirection, SlewTarget, spawn_filter_wheel,
};
use ferrosky_guiding::{GuiderNotification, GuiderSource, SettleSpec};
use ferrosky_imaging::{CaptureRequest, ImagingEvent};
use futures::future::BoxFuture;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

struct Rig {
    core: CoreHandle,
    _dir: tempfile::TempDir,
}

async fn rig(deadman: Duration) -> Rig {
    rig_with(deadman, true).await
}

async fn rig_with(deadman: Duration, sim: bool) -> Rig {
    rig_from(deadman, sim, Vec::new()).await
}

async fn rig_from(deadman: Duration, sim: bool, providers: Vec<Arc<dyn DeviceProvider>>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots::under(dir.path());
    let paths = roots.paths("test");
    paths.ensure_dirs().unwrap();
    // Faster polling so status snapshots follow quickly.
    {
        let store = ferrosky_profile::ProfileStore::open(
            &paths.profiles,
            Arc::new(ferrosky_core::clock::SystemClock),
        )
        .unwrap();
        let id = store.active().id;
        store
            .update_settings(id, |s| {
                s.app.polling_interval_s = 0.1;
                s.devices.camera.device_id = Some("sim:camera".into());
            })
            .unwrap();
        store.flush().await.unwrap();
    }
    let log = logging::init(&paths, &LogConfig::default(), false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let mut opts = CoreOptions::new(
        DaemonConfig::default(),
        paths,
        log,
        Arc::new(tokens),
        InstanceIdentity {
            name: "test".into(),
            id: Uuid::now_v7(),
            port: 0,
        },
    );
    opts.sim = sim;
    opts.extra_providers = providers;
    opts.jog_deadman = deadman;
    let core = Core::start(opts).await.unwrap();
    Rig { core, _dir: dir }
}

async fn done(core: &CoreHandle, snap: &JobSnapshot) -> JobSnapshot {
    core.jobs()
        .wait(snap.id, Duration::from_secs(30))
        .await
        .expect("job exists")
}

async fn connect(core: &CoreHandle, kind: DeviceKind) {
    let j = core.connect_job(kind, None).unwrap();
    let j = done(core, &j).await;
    assert_eq!(j.state, JobStateKind::Succeeded, "{:?}", j.outcome);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guide_frames_and_dither_are_integrated_with_capture() {
    let r = rig(Duration::from_millis(400)).await;
    let core = &r.core;
    connect(core, DeviceKind::Camera).await;
    core.profiles()
        .update_settings(core.profiles().active().id, |s| {
            s.guiding.internal.exposure_s = 0.5;
            s.guiding.dither.every_n_exposures = 2;
            s.guiding.dither.pixels = 1.0;
            s.guiding.dither.settle.pixels = 2.0;
            s.guiding.dither.settle.time_s = 0.0;
        })
        .unwrap();
    let token = core.shutdown_token();
    let guider = core.guider();
    guider
        .connect(Some(GuiderSource::Simulator), token.clone())
        .await
        .unwrap();
    let settled = guider
        .start_guiding(
            false,
            Some(SettleSpec {
                pixels: 2.0,
                time_s: 0.0,
                timeout_s: 120.0,
            }),
            token,
        )
        .await
        .unwrap();
    assert!(settled.success, "{settled:?}");

    let (id, frame) = guider.latest_frame_resource().unwrap();
    let image = core.imaging().frame(id).await.unwrap();
    assert!(std::ptr::eq(
        image.frame.pixels.as_ptr(),
        frame.pixels.as_ptr()
    ));
    assert!(core.imaging().state().borrow().last_image.is_none());

    let mut rx = core.bus().subscribe();
    // Long enough for several guide frames also on a busy computer: the RMS needs them.
    let mut req = CaptureRequest::new(Duration::from_millis(2500), ImageType::Light);
    req.save = false;
    let capture = core.capture_job(req, 3, false).unwrap();
    let result = done(core, &capture).await;
    assert_eq!(
        result.state,
        JobStateKind::Succeeded,
        "{:?}",
        result.outcome
    );
    let mut order = Vec::new();
    while let Ok(entry) = rx.try_recv() {
        match &entry.event {
            Event::Imaging(ImagingEvent::Captured(record)) => {
                order.push(("captured", Some(record.id)));
            }
            Event::Guider(event)
                if !order.is_empty()
                    && matches!(&**event, GuiderEvent::Notification(GuiderNotification::SettleDone(report))
                    if report.success) =>
            {
                order.push(("settled", None));
            }
            _ => {}
        }
    }
    assert_eq!(
        order.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
        ["captured", "captured", "settled", "captured"]
    );
    let final_image = core.imaging().frame(order[3].1.unwrap()).await.unwrap();
    assert!(final_image.meta.image.guider_rms.is_some());
    assert!(core.imaging().frame(id).await.is_err());
    guider.disconnect().await.unwrap();
}

#[tokio::test]
async fn sim_flow_connect_capture_event_order() {
    let r = rig(Duration::from_millis(400)).await;
    let core = &r.core;
    let mut rx = core.bus().subscribe();

    connect(core, DeviceKind::Camera).await;
    let req = CaptureRequest::new(Duration::from_millis(100), ImageType::Light);
    let cap = core.capture_job(req, 1, false).unwrap();
    let cap_id = cap.id;
    let fin = done(core, &cap).await;
    assert_eq!(fin.state, JobStateKind::Succeeded, "{:?}", fin.outcome);
    let Some(JobOutcome::Succeeded(v)) = fin.outcome else {
        panic!("no result")
    };
    assert!(v["imageId"].is_string());
    core.imaging().flush().await;

    // Drain events.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut seen = Vec::new();
    while let Ok(s) = rx.try_recv() {
        seen.push(s);
    }
    let pos = |f: &dyn Fn(&Event) -> bool| seen.iter().position(|s| f(&s.event));
    let connected = pos(&|e| matches!(e, Event::Equipment(EquipmentEvent::Connected { .. })))
        .expect("device connected event");
    let created = pos(
        &|e| matches!(e, Event::Job(ferrosky_app::jobs::JobEvent::Created(s)) if s.id == cap_id),
    )
    .expect("capture job created");
    let captured =
        pos(&|e| matches!(e, Event::Imaging(ImagingEvent::Captured(_)))).expect("captured");
    let finished = pos(
        &|e| matches!(e, Event::Job(ferrosky_app::jobs::JobEvent::Finished(s)) if s.id == cap_id),
    )
    .expect("capture job finished");
    let saved = pos(&|e| matches!(e, Event::Imaging(ImagingEvent::Saved(_)))).expect("saved");
    assert!(connected < created, "connect precedes capture");
    assert!(created < captured && captured < finished);
    assert!(captured < saved);
    assert!(seen.windows(2).all(|w| w[0].seq < w[1].seq));
    assert!(
        seen.iter()
            .any(|s| matches!(s.event, Event::DeviceState(DeviceKind::Camera)))
    );
    assert!(seen.iter().any(|s| matches!(s.event, Event::ImagingState)));

    // The journal mirrors the bus and the connect stored the selection.
    assert!(core.journal().last_seq() > 0);
    assert_eq!(
        core.profiles()
            .active()
            .settings
            .devices
            .camera
            .device_id
            .as_deref(),
        Some("sim:camera")
    );
}

#[tokio::test]
async fn shutdown_mid_exposure_within_budget() {
    let r = rig(Duration::from_millis(400)).await;
    let core = &r.core;
    connect(core, DeviceKind::Camera).await;
    let req = CaptureRequest::new(Duration::from_secs(60), ImageType::Light);
    let cap = core.capture_job(req, 1, false).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let t = Instant::now();
    shutdown(core, Duration::from_secs(5)).await;
    let took = t.elapsed();
    assert!(took < Duration::from_secs(5), "shutdown took {took:?}");
    let j = core.jobs().get(cap.id).unwrap();
    assert_eq!(j.state, JobStateKind::Cancelled, "{:?}", j.outcome);
    assert!(core.shutdown_token().is_cancelled());
    assert!(core.equipment().camera().is_none());
}

#[tokio::test]
async fn jog_deadman_stops_the_axis() {
    let r = rig(Duration::from_millis(400)).await;
    let core = &r.core;
    connect(core, DeviceKind::Mount).await;
    let mount = core.equipment().mount().unwrap();
    let ra = || mount.state().status.unwrap().coordinates.ra.deg();
    let ra0 = ra();
    core.mount_jog(GuideDirection::East, 1.0).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let moving = ra();
    assert!(
        (moving - ra0).abs() > 0.01,
        "axis should move: {ra0} -> {moving}"
    );
    // No refresh: deadman at 400 ms, then it stays put.
    tokio::time::sleep(Duration::from_millis(900)).await;
    let a = ra();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let b = ra();
    assert!((a - b).abs() < 1e-6, "axis kept moving: {a} -> {b}");

    // Refreshing keeps it alive; rate 0 stops it at once.
    for _ in 0..6 {
        core.mount_jog(GuideDirection::West, 1.0).unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    core.mount_jog(GuideDirection::West, 0.0).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let c = ra();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!((c - ra()).abs() < 1e-6);
    assert!(c < b, "west jog moved ra down");

    // Not connected -> error.
    core.equipment()
        .disconnect(DeviceKind::Mount)
        .await
        .unwrap();
    assert!(core.mount_jog(GuideDirection::East, 1.0).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn jog_guard_refuses_motion_while_parked_busy_or_guiding_but_accepts_stop() {
    let r = rig(Duration::from_millis(400)).await;
    let core = &r.core;
    // Rate 0 is accepted even without a mount.
    core.mount_jog(GuideDirection::East, 0.0).unwrap();
    connect(core, DeviceKind::Mount).await;
    let mount = core.equipment().mount().unwrap();
    let here = mount.state().status.unwrap().coordinates;

    // A slew job holds the mount: motion is refused, a stop is not.
    let slew = core
        .slew_job(SlewTarget::Equatorial(Equatorial {
            ra: Angle::from_deg((here.ra.deg() + 120.0).rem_euclid(360.0)),
            dec: Angle::from_deg((here.dec.deg() - 20.0).clamp(-80.0, 80.0)),
            epoch: here.epoch,
        }))
        .unwrap();
    let error = core.mount_jog(GuideDirection::North, 1.0).unwrap_err();
    assert!(error.to_string().contains("busy"), "{error}");
    core.mount_jog(GuideDirection::North, 0.0).unwrap();
    let slew = core
        .jobs()
        .wait(slew.id, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(slew.state, JobStateKind::Succeeded, "{:?}", slew.outcome);

    // Parked: motion is refused, a stop is not.
    let park = core.park_job().unwrap();
    assert_eq!(
        done(core, &park).await.state,
        JobStateKind::Succeeded,
        "park job"
    );
    let error = core.mount_jog(GuideDirection::East, 1.0).unwrap_err();
    assert!(error.to_string().contains("parked"), "{error}");
    core.mount_jog(GuideDirection::East, 0.0).unwrap();
    core.mount_jog(GuideDirection::West, 0.0).unwrap();
}

#[tokio::test]
async fn jog_reverse_flags_swap_the_direction() {
    let r = rig(Duration::from_millis(600)).await;
    let core = &r.core;
    connect(core, DeviceKind::Mount).await;
    let mount = core.equipment().mount().unwrap();
    let ra = || mount.state().status.unwrap().coordinates.ra.deg();
    core.profiles()
        .update_settings(core.profiles().active().id, |s| {
            s.telescope.reverse_ra = true;
        })
        .unwrap();
    let before = ra();
    core.mount_jog(GuideDirection::East, 1.0).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    core.mount_jog(GuideDirection::East, 0.0).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(ra() < before, "reversed East moves RA down");
}

#[tokio::test]
async fn new_slew_preempts_previous() {
    let r = rig(Duration::from_millis(400)).await;
    let core = &r.core;
    connect(core, DeviceKind::Mount).await;
    let here = core
        .equipment()
        .mount()
        .unwrap()
        .state()
        .status
        .unwrap()
        .coordinates;
    let target = |d: f64| {
        SlewTarget::Equatorial(Equatorial {
            ra: here.ra,
            dec: Angle::from_deg((here.dec.deg() - d).clamp(-80.0, 80.0)),
            epoch: here.epoch,
        })
    };
    let first = core.slew_job(target(30.0)).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second = core.slew_job(target(3.0)).unwrap();
    let a = done(core, &first).await;
    let b = done(core, &second).await;
    assert_eq!(a.state, JobStateKind::Cancelled, "{:?}", a.outcome);
    assert_eq!(b.state, JobStateKind::Succeeded, "{:?}", b.outcome);
}

#[tokio::test]
async fn filter_select_applies_focus_offset() {
    let r = rig(Duration::from_millis(400)).await;
    let core = &r.core;
    connect(core, DeviceKind::FilterWheel).await;
    connect(core, DeviceKind::Focuser).await;
    let start = core
        .equipment()
        .focuser()
        .unwrap()
        .state()
        .status
        .unwrap()
        .position;
    let j = core
        .filter_select_job(FilterSelector::Name("Ha".into()), true)
        .unwrap();
    let j = done(core, &j).await;
    assert_eq!(j.state, JobStateKind::Succeeded, "{:?}", j.outcome);
    let Some(JobOutcome::Succeeded(v)) = j.outcome else {
        panic!()
    };
    assert_eq!(v["filterName"], "Ha");
    assert_ne!(v["focusDelta"], 0);
    tokio::time::sleep(Duration::from_millis(250)).await;
    let end = core
        .equipment()
        .focuser()
        .unwrap()
        .state()
        .status
        .unwrap()
        .position;
    assert_eq!(i64::from(end - start), v["focusDelta"].as_i64().unwrap());
    let bad = core
        .filter_select_job(FilterSelector::Name("nope".into()), false)
        .unwrap();
    assert_eq!(done(core, &bad).await.state, JobStateKind::Failed);
}

/// A wheel that keeps the names of its filters, as a Moravian one does.
struct NamedWheel;

#[allow(
    clippy::unused_async_trait_impl,
    reason = "the driver trait is async, this wheel has nothing to wait for"
)]
impl FilterWheelDriver for NamedWheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        Ok(FilterWheelCaps {
            names: vec!["L".into(), " ".into(), "Ha ".into()],
            focus_offsets: vec![0, 0, 120],
        })
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        Ok(FilterWheelStatus {
            slot: Some(0),
            filter_name: Some("L".into()),
            moving: false,
        })
    }

    async fn set_slot(&mut self, _slot: u16) -> DeviceResult<()> {
        Ok(())
    }
}

struct NamedWheelProvider;

impl DeviceProvider for NamedWheelProvider {
    fn backend(&self) -> &'static str {
        "named"
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        let found = (kind == DeviceKind::FilterWheel)
            .then(|| DeviceDescriptor::new("named:wheel", "Wheel", "named", kind));
        Box::pin(async { Ok(found.into_iter().collect()) })
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async { Ok(spawn_filter_wheel(NamedWheel, ctx).into()) })
    }
}

#[tokio::test]
async fn a_profile_without_filters_takes_them_from_the_wheel() {
    let r = rig_from(
        Duration::from_millis(400),
        true,
        vec![Arc::new(NamedWheelProvider)],
    )
    .await;
    let core = &r.core;
    let filters = || core.profiles().active().settings.filters.clone();
    let id = core.profiles().active().id;
    core.profiles()
        .update_settings(id, |s| s.filters.clear())
        .unwrap();

    let wheel = Some("sim:filter-wheel".to_owned());
    let job = core.connect_job(DeviceKind::FilterWheel, wheel).unwrap();
    assert_eq!(done(core, &job).await.state, JobStateKind::Succeeded);
    assert!(filters().is_empty(), "simulated filters are not the user's");
    core.equipment()
        .disconnect(DeviceKind::FilterWheel)
        .await
        .unwrap();

    let wheel = Some("named:wheel".to_owned());
    let connect = || core.connect_job(DeviceKind::FilterWheel, wheel.clone());
    let job = done(core, &connect().unwrap()).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    let found: Vec<_> = filters()
        .into_iter()
        .map(|f| (f.slot, f.name, f.focus_offset_steps))
        .collect();
    assert_eq!(found, [(0, "L".to_owned(), 0), (2, "Ha".to_owned(), 120)]);

    // Names that are there already stay.
    core.profiles()
        .update_settings(id, |s| s.filters[0].name = "Luminance".into())
        .unwrap();
    core.equipment()
        .disconnect(DeviceKind::FilterWheel)
        .await
        .unwrap();
    let job = done(core, &connect().unwrap()).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    assert_eq!(filters()[0].name, "Luminance");
}

#[tokio::test]
async fn warming_and_switching_off_end_a_running_cooling_ramp() {
    let r = rig(Duration::from_millis(400)).await;
    let core = &r.core;
    connect(core, DeviceKind::Camera).await;
    let camera = core.equipment().camera().unwrap();
    let long = Duration::from_secs(600);
    let ramp = || camera.state().status.unwrap().temperature_ramp;
    let cool = || async {
        let job = core.cooling_job(DeviceKind::Camera, -10.0, long).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while ramp().target_c != Some(-10.0) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        job
    };

    let cooling = cool().await;
    let warming = core
        .warming_job(DeviceKind::Camera, Duration::ZERO)
        .unwrap();
    assert_eq!(done(core, &cooling).await.state, JobStateKind::Cancelled);
    let warming = done(core, &warming).await;
    assert_eq!(
        warming.state,
        JobStateKind::Succeeded,
        "{:?}",
        warming.outcome
    );
    assert!(!camera.state().status.unwrap().cooler_on);

    let cooling = cool().await;
    camera.set_cooler(false).await.unwrap();
    assert_ne!(done(core, &cooling).await.state, JobStateKind::Succeeded);
    assert!(!camera.state().status.unwrap().cooler_on && !ramp().active);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn camera_defaults_apply_on_connect_and_after_a_change() {
    let r = rig(Duration::from_millis(400)).await;
    let core = &r.core;
    let id = core.profiles().active().id;
    core.profiles()
        .update_settings(id, |s| {
            s.camera.gain = Some(120);
            s.camera.binning = 2;
        })
        .unwrap();
    connect(core, DeviceKind::Camera).await;
    let camera = core.equipment().camera().unwrap();
    let status = camera.state().status.unwrap();
    assert_eq!((status.gain, status.binning), (Some(120), 2));

    core.profiles()
        .update_settings(id, |s| {
            s.camera.gain = Some(130);
            s.camera.bayer_override = Some("gbrg".into());
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while camera.state().status.unwrap().gain != Some(130) {
        assert!(Instant::now() < deadline, "the change did not arrive");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let mut req = CaptureRequest::new(Duration::from_millis(50), ImageType::Light);
    req.save = false;
    let capture = core.capture_job(req, 1, false).unwrap();
    let result = done(core, &capture).await;
    assert_eq!(
        result.state,
        JobStateKind::Succeeded,
        "{:?}",
        result.outcome
    );
    let last = core.imaging().state().borrow().last_image.unwrap();
    let image = core.imaging().frame(last).await.unwrap();
    assert_eq!(
        image.frame.sensor_type,
        ferrosky_core::frame::SensorType::Gbrg
    );
    shutdown(core, Duration::from_secs(5)).await;
}

/// Profiles made before 0.2.51 start with the simulated camera.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_simulator_no_profile_keeps_its_camera() {
    let camera = |core: &CoreHandle| {
        let profile = core.profiles().active();
        profile.settings.devices.camera.device_id.clone()
    };
    let real = rig_with(Duration::from_millis(400), false).await;
    assert_eq!(camera(&real.core), None);
    shutdown(&real.core, Duration::from_secs(5)).await;
    let simulated = rig(Duration::from_millis(400)).await;
    assert_eq!(camera(&simulated.core).as_deref(), Some("sim:camera"));
    shutdown(&simulated.core, Duration::from_secs(5)).await;
}
