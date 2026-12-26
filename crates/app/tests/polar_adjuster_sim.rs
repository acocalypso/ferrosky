// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The motorized polar adjuster of the daemon against the simulator: an alignment that closes the
//! loop by itself, and everything that has to stop the motors.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ferrosky_app::config::{DaemonConfig, LogConfig, PlateSolveConfig};
use ferrosky_app::events::Event;
use ferrosky_app::jobs::{JobOutcome, JobSnapshot, JobStateKind};
use ferrosky_app::polar::{
    PaAdjusterOutcome, PaStep, PolarEvent, PolarSessionPhase, PolarSessionSnapshot,
};
use ferrosky_app::polar_adjuster::PolarAdjusterServiceError;
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, logging, paths::Roots, tokens::TokenStore,
};
use ferrosky_astrometry::local_sidereal_time;
use ferrosky_core::CancellationToken;
use ferrosky_core::coords::Horizontal;
use ferrosky_core::error::DeviceError;
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::units::Angle;
use ferrosky_dev_sim::config::SiteCfg;
use ferrosky_proto::{
    PolarAdjusterAxis, PolarAdjusterCalibrateRequest, PolarAdjusterCalibration,
    PolarAdjusterConfigRequest, PolarAdjusterKind, PolarAdjusterMoveRequest,
    PolarAdjusterOperation, PolarAdjusterPosition, PolarMethod, PolarStartPosition,
    PolarStartRequest,
};
use serde_json::json;
use uuid::Uuid;

const PATIENCE: Duration = Duration::from_secs(120);

struct Rig {
    core: CoreHandle,
    _dir: tempfile::TempDir,
}

/// Right ascension four hours before the meridian at the simulated site. The motors rightly pause close to due
/// east and west, so a fixed star would fail these tests at some hours of the day.
fn initial_ra_deg() -> f64 {
    let site = Angle::from_deg(SiteCfg::default().longitude_deg);
    (local_sidereal_time(jiff::Timestamp::now(), site).deg() + 60.0).rem_euclid(360.0)
}

async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let paths = Roots::under(dir.path()).paths("polar-adjuster");
    paths.ensure_dirs().unwrap();
    let log = logging::init(&paths, &LogConfig::default(), false);
    let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
    let config = DaemonConfig {
        sim: Some(json!({ "mount": {
            "initialRaDeg": initial_ra_deg(),
            "slewRateDegS": 30.0,
            "polarAzimuthErrorArcmin": 8.0,
            "polarAltitudeErrorArcmin": -5.0,
        }})),
        platesolve: Some(PlateSolveConfig {
            simulator: true,
            ..PlateSolveConfig::default()
        }),
        ..DaemonConfig::default()
    };
    let identity = InstanceIdentity {
        name: "polar-adjuster".into(),
        id: Uuid::now_v7(),
        port: 0,
    };
    let mut options = CoreOptions::new(config, paths, log, Arc::new(tokens), identity);
    options.sim = true;
    let core = Core::start(options).await.unwrap();
    let rig = Rig { core, _dir: dir };
    for kind in [DeviceKind::Camera, DeviceKind::Mount] {
        let job = rig.core.connect_job(kind, None).unwrap();
        rig.succeeds(&job).await;
    }
    rig.choose(PolarAdjusterKind::Simulator).await.unwrap();
    let mut settings = rig.core.polar_adjuster().snapshot().settings.unwrap();
    settings.settle_s = 0.1;
    let request = PolarAdjusterConfigRequest {
        settings: Some(settings),
        ..choice(PolarAdjusterKind::Simulator)
    };
    rig.core.polar_adjuster().configure(request).await.unwrap();
    let job = rig.core.polar_adjuster_connect_job().unwrap();
    rig.succeeds(&job).await;
    rig
}

impl Rig {
    async fn choose(&self, kind: PolarAdjusterKind) -> Result<(), DeviceError> {
        self.core.polar_adjuster().configure(choice(kind)).await
    }

    async fn done(&self, job: Uuid) -> JobSnapshot {
        self.core.jobs().wait(job, PATIENCE).await.unwrap()
    }

    async fn succeeds(&self, job: &JobSnapshot) {
        let job = self.done(job.id).await;
        assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    }

    fn align(&self) -> PolarSessionSnapshot {
        self.core.start_polar(alignment()).unwrap()
    }

    fn move_by(&self, arcmin: f64) -> Result<JobSnapshot, PolarAdjusterServiceError> {
        self.core.polar_adjuster_move_job(PolarAdjusterMoveRequest {
            axis: PolarAdjusterAxis::Altitude,
            arcmin,
        })
    }

    fn operation(&self) -> Option<PolarAdjusterOperation> {
        self.core.polar_adjuster().snapshot().operation
    }

    async fn until(&self, what: &str, mut reached: impl FnMut(&CoreHandle) -> bool) {
        let wait = async {
            while !reached(&self.core) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        assert!(tokio::time::timeout(PATIENCE, wait).await.is_ok(), "{what}");
    }

    /// Wait until an axis turns.
    async fn moving(&self) {
        self.until("the motors never moved", |core| {
            let status = core.polar_adjuster().snapshot().status;
            status.is_some_and(|status| status.moving)
        })
        .await;
    }

    /// Where the axes rest; fails when they still turn.
    async fn at_rest(&self) -> PolarAdjusterPosition {
        self.core.polar_adjuster().stop().await.unwrap();
        self.until("the motors never stopped", |core| {
            let status = core.polar_adjuster().snapshot().status;
            status.is_some_and(|status| !status.moving)
        })
        .await;
        self.core
            .polar_adjuster()
            .snapshot()
            .status
            .unwrap()
            .position
    }

    fn session(&self, id: Uuid) -> PolarSessionSnapshot {
        self.core.polar().get(id).unwrap()
    }

    /// Latest step of the motors, and whether they go on.
    fn step(&self, id: Uuid) -> Option<(PaAdjusterOutcome, Option<String>, bool)> {
        match self.session(id).adjuster.as_deref()? {
            PolarEvent::Adjuster {
                step, automatic, ..
            } => Some((
                step.outcome,
                step.reason.as_ref().map(|reason| reason.id.to_string()),
                *automatic,
            )),
            other => panic!("{other:?}"),
        }
    }

    /// Wait until the session goes on without the motors, and return the reason.
    async fn manual(&self, id: Uuid) -> (PaAdjusterOutcome, Option<String>) {
        self.until("the motors still take part", |_| {
            self.step(id).is_some_and(|(_, _, automatic)| !automatic)
        })
        .await;
        let (outcome, reason, _) = self.step(id).unwrap();
        (outcome, reason)
    }
}

fn choice(kind: PolarAdjusterKind) -> PolarAdjusterConfigRequest {
    PolarAdjusterConfigRequest {
        kind,
        address: String::new(),
        automatic: None,
        settings: None,
        confirm_move_cap: false,
    }
}

fn alignment() -> PolarStartRequest {
    PolarStartRequest {
        exposure_s: Some(0.05),
        binning: Some(4),
        tolerance_arcmin: Some(1.0),
        auto_finish: Some(true),
        ..PolarStartRequest::default()
    }
}

fn reason<T>(result: Result<T, PolarAdjusterServiceError>) -> String {
    match result.err().expect("refused") {
        PolarAdjusterServiceError::Device(error) => error.reason.unwrap().id.into_owned(),
        PolarAdjusterServiceError::Job(error) => panic!("{error}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_alignment_with_motors_converges_and_finishes_by_itself() {
    let rig = rig().await;
    let mut events = rig.core.bus().subscribe();
    let session = rig.align();
    let job = rig.done(session.job_id).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    let ended = rig.session(session.id);
    let end = ended.result.unwrap();
    assert!(end.achieved);
    let error = end.final_measurement.as_ref().unwrap().error.unwrap();
    assert!(error.total().arcmin() <= 1.0);
    assert_eq!(rig.step(session.id).unwrap().0, PaAdjusterOutcome::Finished);
    assert_eq!(rig.operation(), None);
    // The motors turned back what the simulated mount was off by.
    let position = rig.at_rest().await;
    assert!(
        (position.azimuth_arcmin.abs() - 8.0).abs() < 1.5,
        "{position:?}"
    );
    assert!(
        (position.altitude_arcmin.abs() - 5.0).abs() < 1.5,
        "{position:?}"
    );

    let mut outcomes = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let Event::Polar(event) = event.event
            && let PolarEvent::Adjuster { step, .. } = &*event
        {
            outcomes.push(step.outcome);
        }
    }
    assert_eq!(outcomes.first(), Some(&PaAdjusterOutcome::Started));
    assert_eq!(outcomes.last(), Some(&PaAdjusterOutcome::Finished));
    assert!(outcomes.contains(&PaAdjusterOutcome::Moved));
    assert!(outcomes.contains(&PaAdjusterOutcome::Held));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pole_method_turns_once_and_the_motors_finish_it() {
    let rig = rig().await;
    let mut events = rig.core.bus().subscribe();
    let latitude = ferrosky_dev_sim::SimConfig::default().site.latitude_deg;
    let session = rig
        .core
        .start_polar(PolarStartRequest {
            method: Some(PolarMethod::Pole),
            slew_rate_deg_s: Some(20.0),
            start: Some(PolarStartPosition {
                altitude_deg: latitude + 1.0,
                azimuth_deg: 0.0,
            }),
            ..alignment()
        })
        .unwrap();
    let job = rig.done(session.job_id).await;
    assert_eq!(job.state, JobStateKind::Succeeded, "{:?}", job.outcome);
    assert!(rig.session(session.id).result.unwrap().achieved);
    let position = rig.at_rest().await;
    assert!(
        (position.azimuth_arcmin.abs() - 8.0).abs() < 1.5
            && (position.altitude_arcmin.abs() - 5.0).abs() < 1.5,
        "{position:?}"
    );

    let (mut steps, mut first) = (Vec::new(), None);
    while let Ok(event) = events.try_recv() {
        let Event::Polar(event) = event.event else {
            continue;
        };
        match &*event {
            PolarEvent::Step { step, .. } => steps.push(*step),
            PolarEvent::Measurement { measurement, .. } => {
                first.get_or_insert(*measurement);
            }
            _ => {}
        }
    }
    assert!(!steps.contains(&PaStep::Measuring3), "{steps:?}");
    assert_eq!(
        steps[..3],
        [PaStep::Measuring1, PaStep::Measuring2, PaStep::Adjusting]
    );
    let first = first.unwrap();
    let error = first.error.unwrap();
    assert!((error.azimuth.arcmin() - 8.0).abs() < 0.5, "{error:?}");
    assert!((error.altitude.arcmin() + 5.0).abs() < 0.5, "{error:?}");
    assert_eq!(first.turn_mismatch, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pause_stops_the_axes_and_a_resume_goes_on_with_them() {
    let rig = rig().await;
    let session = rig.align();
    rig.moving().await;
    assert_eq!(rig.operation(), Some(PolarAdjusterOperation::Align));
    assert_eq!(reason(rig.move_by(1.0)), "polar-adjuster-session-active");
    rig.core.polar().pause(session.id).unwrap();
    rig.until("the run goes on", |_| rig.operation().is_none())
        .await;
    let position = rig.at_rest().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.at_rest().await, position);
    assert_eq!(rig.session(session.id).phase, PolarSessionPhase::Paused);

    // The pause leaves the axes to the operator.
    rig.succeeds(&rig.move_by(0.5).unwrap()).await;
    rig.core.polar().resume(session.id).unwrap();
    rig.done(session.job_id).await;
    assert!(rig.session(session.id).result.unwrap().achieved);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_adjuster_leaves_the_session_to_the_operator() {
    let rig = rig().await;
    let session = rig.align();
    rig.moving().await;
    rig.core.polar_adjuster().stop().await.unwrap();
    // Clients hear of it now, not with the next measurement.
    rig.core.polar().note_motors_stopped();
    let (outcome, _, automatic) = rig.step(session.id).unwrap();
    assert!(outcome == PaAdjusterOutcome::Stopped && !automatic);
    let (outcome, _) = rig.manual(session.id).await;
    assert_eq!(outcome, PaAdjusterOutcome::Stopped);
    // The step says so at once; the run itself ends a moment later.
    rig.until("the run goes on", |_| rig.operation().is_none())
        .await;
    assert_eq!(rig.session(session.id).phase, PolarSessionPhase::Running);
    rig.core.polar().stop(session.id).unwrap();
    rig.done(session.job_id).await;
    let end = rig.session(session.id).result.unwrap();
    assert!(!end.achieved);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_a_session_stops_a_move() {
    let rig = rig().await;
    let session = rig.align();
    rig.moving().await;
    rig.core.polar().stop(session.id).unwrap();
    let job = rig.done(session.job_id).await;
    assert_eq!(job.state, JobStateKind::Cancelled);
    assert_eq!(rig.operation(), None);
    let position = rig.at_rest().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.at_rest().await, position);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_emergency_stop_stops_sessions_and_hand_moves() {
    let rig = rig().await;
    let hand = rig.move_by(9.0).unwrap();
    rig.moving().await;
    let stop = rig.core.stop_all_job().unwrap();
    let stop = rig.done(stop.id).await;
    let Some(JobOutcome::Succeeded(report)) = stop.outcome else {
        panic!("{:?}", stop.outcome);
    };
    let steps = report["steps"].as_array().unwrap();
    let step = steps
        .iter()
        .find(|step| step["step"] == "stop_polar_adjuster")
        .unwrap();
    assert_eq!(step["status"], "done", "{step}");
    assert_eq!(rig.done(hand.id).await.state, JobStateKind::Cancelled);
    let position = rig.at_rest().await;
    assert!(position.altitude_arcmin < 9.0);

    let session = rig.align();
    rig.moving().await;
    let stop = rig.core.stop_all_job().unwrap();
    rig.done(stop.id).await;
    let job = rig.done(session.job_id).await;
    assert_eq!(job.state, JobStateKind::Cancelled);
    let position = rig.at_rest().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.at_rest().await, position);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_adjuster_does_not_end_the_session() {
    let rig = rig().await;
    let session = rig.align();
    rig.moving().await;
    rig.core.polar_adjuster().disconnect().await.unwrap();
    rig.manual(session.id).await;
    let measured = || match rig.session(session.id).measurement.as_deref() {
        Some(PolarEvent::Measurement { measurement, .. }) => measurement.sample_index,
        _ => 0,
    };
    let before = measured();
    rig.until("no further measurement", |_| measured() > before + 1)
        .await;
    assert_eq!(rig.session(session.id).phase, PolarSessionPhase::Running);
    rig.core.polar().stop(session.id).unwrap();
    rig.done(session.job_id).await;
    assert!(!rig.session(session.id).result.unwrap().achieved);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_request_and_the_profile_decide_about_the_motors() {
    let rig = rig().await;
    let start = |automatic| {
        rig.core.start_polar(PolarStartRequest {
            automatic,
            ..alignment()
        })
    };
    let session = start(Some(false)).unwrap();
    rig.until("no measurement", |_| {
        rig.session(session.id).measurement.is_some()
    })
    .await;
    assert_eq!(rig.step(session.id), None);
    rig.core.polar().stop(session.id).unwrap();
    rig.done(session.job_id).await;

    rig.core.polar_adjuster().disconnect().await.unwrap();
    assert!(start(Some(true)).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn hand_moves_home_and_their_refusals() {
    let rig = rig().await;
    let core = &rig.core;
    assert_eq!(reason(rig.move_by(0.0)), "polar-adjuster-move-range");
    assert_eq!(reason(rig.move_by(f64::NAN)), "polar-adjuster-move-range");
    assert_eq!(reason(rig.move_by(1.0e6)), "polar-adjuster-move-range");
    assert_eq!(
        reason(core.polar_adjuster_home_job().await),
        "polar-adjuster-no-home"
    );
    assert_eq!(
        reason(core.polar_adjuster_calibrate_job(PolarAdjusterCalibrateRequest::default())),
        "polar-adjuster-cannot-calibrate"
    );

    core.polar_adjuster().set_home().await.unwrap();
    let hand = rig.move_by(6.0).unwrap();
    assert!(matches!(
        rig.move_by(1.0),
        Err(PolarAdjusterServiceError::Job(_))
    ));
    let busy = core.polar_adjuster().set_home().await.unwrap_err();
    assert_eq!(busy.reason.unwrap().id, "polar-adjuster-busy");
    rig.succeeds(&hand).await;
    assert!((rig.at_rest().await.altitude_arcmin - 6.0).abs() < 1e-6);
    rig.succeeds(&core.polar_adjuster_home_job().await.unwrap())
        .await;
    assert!(rig.at_rest().await.altitude_arcmin.abs() < 1e-6);

    // Another adjuster needs a disconnect first.
    let error = rig.choose(PolarAdjusterKind::Oapa).await.unwrap_err();
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-connected");
    core.polar_adjuster().disconnect().await.unwrap();
    assert_eq!(reason(rig.move_by(1.0)), "polar-adjuster-not-connected");
    rig.choose(PolarAdjusterKind::None).await.unwrap();
    let job = core.polar_adjuster_connect_job().unwrap();
    assert_eq!(rig.done(job.id).await.state, JobStateKind::Failed);
    let last = core.polar_adjuster().snapshot().last_error.unwrap();
    assert_eq!(last.reason.as_deref(), Some("polar-adjuster-none"));
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_are_checked_and_kept_in_the_profile() {
    let rig = rig().await;
    let service = rig.core.polar_adjuster();
    let stored = || rig.core.profiles().active().settings.polar_adjuster.clone();
    let mut settings = service.snapshot().settings.unwrap();
    settings.azimuth.reversed = true;
    settings.settle_s = 1.5;
    service
        .configure(PolarAdjusterConfigRequest {
            automatic: Some(false),
            settings: Some(settings),
            ..choice(PolarAdjusterKind::Simulator)
        })
        .await
        .unwrap();
    assert_eq!(service.snapshot().settings, Some(settings));
    assert_eq!(stored().settings, Some(settings));
    assert!(!stored().automatic);
    // What a request leaves out stays.
    rig.choose(PolarAdjusterKind::Simulator).await.unwrap();
    assert_eq!(stored().settings, Some(settings));
    assert!(!stored().automatic);

    service.disconnect().await.unwrap();
    let oapa = |address: &str, cap: Option<f64>, confirm| {
        let mut request = PolarAdjusterConfigRequest {
            address: address.into(),
            confirm_move_cap: confirm,
            ..choice(PolarAdjusterKind::Oapa)
        };
        if let Some(cap) = cap {
            let mut settings = settings;
            settings.oapa.move_cap_arcmin = cap;
            request.settings = Some(settings);
        }
        service.configure(request)
    };
    let refused = |error: DeviceError| error.reason.unwrap().id.into_owned();
    let error = oapa("", None, false).await.unwrap_err();
    assert_eq!(refused(error), "polar-adjuster-address-invalid");
    assert_eq!(stored().kind, PolarAdjusterKind::Simulator);
    oapa("127.0.0.1", None, false).await.unwrap();
    // Another adjuster starts with its own settings.
    assert_eq!(stored().settings, None);
    let large = service.snapshot().move_cap_confirm_above_arcmin + 1.0;
    let error = oapa("127.0.0.1", Some(large), false).await.unwrap_err();
    assert_eq!(refused(error), "polar-adjuster-move-cap-unconfirmed");
    oapa("127.0.0.1", Some(large), true).await.unwrap();
    let cap = stored().settings.unwrap().oapa.move_cap_arcmin;
    assert!((cap - large).abs() < 1e-9);
}

/// The TCP side of an AAPA whose axes move at once. A move stays busy until `turned` is set, so
/// that the test can turn the sky meanwhile.
fn aapa(turned: Arc<AtomicBool>, moving: Arc<AtomicBool>) -> String {
    use std::io::{BufRead as _, BufReader, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let mut position = [0_i32; 2];
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                let Ok(line) = line else { break };
                let steps = line
                    .get(1..)
                    .and_then(|steps| steps.trim().parse::<i32>().ok());
                let reply = match (line.trim(), steps) {
                    (":STATUS", _) => {
                        let busy = moving.load(Ordering::SeqCst) && !turned.load(Ordering::SeqCst);
                        let [x, y] = position;
                        format!(
                            "POSX:{x} POSY:{y} BUSYX:{} BUSYY:0 HOMED:1 MINY:-90000 MAXY:90000 \
                             SPDX:1500 ACCX:500 SPDY:1500 ACCY:500 MSX:32 MSY:32",
                            u8::from(busy)
                        )
                    }
                    (":STOP", _) => "OK STOPPED".to_owned(),
                    (line, Some(steps)) => {
                        position[usize::from(line.starts_with('Y'))] += steps;
                        moving.store(true, Ordering::SeqCst);
                        format!("{}: {steps}", &line[..1])
                    }
                    (line, None) => format!("OK {line}"),
                };
                if writeln!(stream, "{reply}").is_err() {
                    break;
                }
            }
        }
    });
    address
}

#[tokio::test(flavor = "multi_thread")]
async fn an_aapa_measures_its_gear_ratio_before_it_may_align() {
    let rig = rig().await;
    let service = rig.core.polar_adjuster();
    service.disconnect().await.unwrap();
    let flags = [(); 2].map(|()| Arc::new(AtomicBool::new(false)));
    let [turned, moving] = flags.clone();
    let address = aapa(turned.clone(), moving.clone());
    let request = PolarAdjusterConfigRequest {
        address,
        ..choice(PolarAdjusterKind::Aapa)
    };
    service.configure(request).await.unwrap();
    rig.succeeds(&rig.core.polar_adjuster_connect_job().unwrap())
        .await;
    let both = [PolarAdjusterAxis::Azimuth, PolarAdjusterAxis::Altitude];
    let state = service.snapshot();
    assert_eq!(state.gear_ratio_missing, both);
    assert_eq!(
        state.capabilities.unwrap().calibration,
        PolarAdjusterCalibration::GearRatio
    );
    let stored = || {
        let profile = rig.core.profiles().active();
        profile.settings.polar_adjuster.settings.unwrap()
    };
    // The device makes 32 microsteps instead of 16, and the profile knows it now.
    assert_eq!(stored().aapa.azimuth.microsteps, 32);

    // Without the ratio a session measures on, by hand.
    let session = rig.align();
    let (outcome, why) = rig.manual(session.id).await;
    assert_eq!(outcome, PaAdjusterOutcome::Failed);
    assert_eq!(why.as_deref(), Some("polar-adjuster-gear-ratio"));
    rig.core.polar().stop(session.id).unwrap();
    rig.done(session.job_id).await;
    assert!(!moving.load(Ordering::SeqCst));

    // Turning the telescope during the move stands for the turn of the base.
    let mount = rig.core.equipment().mount().unwrap();
    let field = |azimuth: f64| Horizontal {
        alt: Angle::from_deg(45.0),
        az: Angle::from_deg(azimuth),
    };
    let token = CancellationToken::new();
    mount.slew_alt_az(field(10.0), &token).await.unwrap();
    let job = rig
        .core
        .polar_adjuster_calibrate_job(PolarAdjusterCalibrateRequest {
            exposure_s: Some(0.05),
            binning: Some(4),
            axis: Some(PolarAdjusterAxis::Azimuth),
            steps: Some(5_000),
            ..PolarAdjusterCalibrateRequest::default()
        })
        .unwrap();
    rig.until("the axis never moved", |_| moving.load(Ordering::SeqCst))
        .await;
    mount.slew_alt_az(field(12.0), &token).await.unwrap();
    turned.store(true, Ordering::SeqCst);
    let job = rig.done(job.id).await;
    let Some(JobOutcome::Succeeded(result)) = job.outcome else {
        panic!("{:?}", job.outcome);
    };
    // 5000 steps of a motor with 6400 per turn moved the axis by about 2 degrees.
    let ratio = 5_000.0 * 21_600.0 / (120.0 * 6_400.0);
    let measured = result["axes"][0]["ratio"].as_f64().unwrap();
    assert!((measured / ratio - 1.0).abs() < 0.15, "{result}");
    assert_eq!(result["axes"][0]["reversedFits"], true);
    assert!((stored().aapa.azimuth.gear.ratio - measured).abs() < 1e-9);
    assert_eq!(
        service.snapshot().gear_ratio_missing,
        [PolarAdjusterAxis::Altitude]
    );
}
