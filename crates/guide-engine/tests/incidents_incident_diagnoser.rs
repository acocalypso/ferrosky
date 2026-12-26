// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Incidents/IncidentDiagnoserTests.cs

//! Exercises incident classification, evidence and precedence with synthetic guide frames.

#![allow(
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    reason = "the upstream tests assert exact evidence values and truncate pulse durations"
)]

use ferrosky_guide_engine::{
    Time,
    core::{
        directions::{GuideDirection, PierSide},
        guide_point::GuidePoint,
        hardware::MountSnapshot,
        param_value::ParamMap,
    },
    guiding::{events::StarInfo, guide_errors::GuideErrorCode as Error, state::GuiderState},
    incidents::{
        Incident, IncidentCause as Cause, IncidentContext, IncidentDiagnosis, IncidentEndReason,
        IncidentEvidence, IncidentFrameRecord, IncidentKind as Kind, IncidentMarker,
        IncidentMarkerType, IncidentTags, IncidentTrigger, diagnoser::IncidentDiagnoser,
    },
    simulation::dotnet_random::DotnetRandom,
};
use jiff::SignedDuration;

use GuideDirection::{North, South, West};

const FIELD: [(f64, f64, f64); 5] = [
    (600.0, 400.0, 40.0),
    (700.0, 460.0, 30.0),
    (520.0, 300.0, 25.0),
    (660.0, 250.0, 20.0),
    (470.0, 520.0, 35.0),
];

fn t0() -> Time {
    "2026-09-25T22:00:00Z".parse().unwrap()
}

fn offset(time: Time, s: f64) -> Time {
    time + SignedDuration::try_from_secs_f64(s).unwrap()
}

fn mount() -> MountSnapshot {
    MountSnapshot {
        is_connected: true,
        is_tracking: true,
        pier_side: PierSide::West,
        declination_deg: Some(20.0),
        right_ascension_hours: Some(5.0),
        guide_rate_ra: Some(0.5),
        guide_rate_dec: Some(0.5),
        ..MountSnapshot::default()
    }
}

fn calibrated() -> IncidentContext {
    IncidentContext {
        search_region_px: 15,
        max_ra_duration_ms: 2000,
        max_dec_duration_ms: 2000,
        ra_rate_px_per_ms: Some(0.005),
        dec_rate_px_per_ms: Some(0.005),
        ra_angle_deg: Some(0.0),
        dec_angle_deg: Some(90.0),
        ..IncidentContext::default()
    }
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags in the upstream test fixture"
)]
struct FrameSpec {
    time_seconds: f64,
    state: GuiderState,
    shift: (f64, f64),
    lock: (f64, f64),
    transparency: f64,
    hfd_factor: f64,
    primary_factor: f64,
    primary_mass_factor: f64,
    primary_offset: (f64, f64),
    secondary_factors: [f64; 4],
    secondaries_stale: bool,
    no_secondaries: bool,
    fallback_rejected: bool,
    lost: bool,
    estimated: bool,
    lost_status: Option<&'static str>,
    ra_ms: i32,
    ra_direction: Option<GuideDirection>,
    ra_limited: bool,
    dec_ms: i32,
    dec_direction: Option<GuideDirection>,
    settling: bool,
    dithering: bool,
    mount: Option<MountSnapshot>,
    calibration_direction: Option<&'static str>,
    calibration_step: Option<i32>,
}

impl Default for FrameSpec {
    fn default() -> Self {
        Self {
            time_seconds: 0.0,
            state: GuiderState::Guiding,
            shift: (0.0, 0.0),
            lock: (0.0, 0.0),
            transparency: 1.0,
            hfd_factor: 1.0,
            primary_factor: 1.0,
            primary_mass_factor: 1.0,
            primary_offset: (0.0, 0.0),
            secondary_factors: [1.0; 4],
            secondaries_stale: false,
            no_secondaries: false,
            fallback_rejected: false,
            lost: false,
            estimated: false,
            lost_status: None,
            ra_ms: 0,
            ra_direction: None,
            ra_limited: false,
            dec_ms: 0,
            dec_direction: None,
            settling: false,
            dithering: false,
            mount: Some(mount()),
            calibration_direction: None,
            calibration_step: None,
        }
    }
}

impl FrameSpec {
    fn ra(&mut self, dir: GuideDirection, ms: i32) -> &mut Self {
        self.ra_direction = (ms > 0).then_some(dir);
        self.ra_ms = ms;
        self
    }

    fn limited_ra(&mut self, dir: GuideDirection, ms: i32) -> &mut Self {
        self.ra_limited = true;
        self.ra(dir, ms)
    }

    fn dec(&mut self, dir: GuideDirection, ms: i32) {
        self.dec_direction = Some(dir);
        self.dec_ms = ms;
    }

    fn calibrate(&mut self, direction: &'static str, step: i32) -> &mut Self {
        self.calibration_direction = Some(direction);
        self.calibration_step = Some(step);
        self.state = GuiderState::Calibrating;
        self
    }
}

struct Builder {
    specs: Vec<FrameSpec>,
    triggers: Vec<IncidentTrigger>,
    markers: Vec<IncidentMarker>,
    context: IncidentContext,
    pixel_scale: f64,
    star_lists: bool,
    end_reason: IncidentEndReason,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            specs: Vec::new(),
            triggers: Vec::new(),
            markers: Vec::new(),
            context: calibrated(),
            pixel_scale: 1.5,
            star_lists: true,
            end_reason: IncidentEndReason::Recovered,
        }
    }
}

fn frame_number(i: usize) -> i64 {
    1000 + i64::try_from(i).unwrap()
}

impl Builder {
    fn add(&mut self, count: i32, mut configure: impl FnMut(&mut FrameSpec, i32)) -> &mut Self {
        for i in 0..count {
            let mut spec = FrameSpec::default();
            if let Some(previous) = self.specs.last() {
                spec.time_seconds = previous.time_seconds + 2.0;
                spec.shift = previous.shift;
                spec.lock = previous.lock;
            }
            configure(&mut spec, i);
            self.specs.push(spec);
        }
        self
    }

    fn calm(&mut self, count: i32) -> &mut Self {
        self.add(count, |_, _| {})
    }

    fn time_of(&self, i: usize) -> Time {
        offset(t0(), self.specs[i].time_seconds)
    }

    fn trigger(
        &mut self,
        kind: Kind,
        code: Option<Error>,
        detail: Option<&str>,
        index: Option<usize>,
    ) -> &mut Self {
        let at = index.or_else(|| self.specs.len().checked_sub(1));
        self.triggers.push(IncidentTrigger {
            time: at.map_or_else(t0, |i| self.time_of(i)),
            kind,
            code,
            message: format!("{kind:?}"),
            detail: detail.map(str::to_owned),
            frame: at.map(frame_number),
        });
        self
    }

    fn mark(&mut self, kind: Kind, index: usize) {
        self.trigger(kind, None, None, Some(index));
    }

    fn end(&mut self, kind: Kind) {
        self.trigger(kind, None, None, None);
    }

    fn marker(&mut self, marker_type: IncidentMarkerType, index: usize) -> &mut Self {
        self.markers.push(IncidentMarker {
            time: self.time_of(index),
            frame: Some(frame_number(index)),
            marker_type,
            text: None,
        });
        self
    }

    fn build(&self) -> Incident {
        let mut rng = DotnetRandom::new(7);
        let frames = self
            .specs
            .iter()
            .enumerate()
            .map(|(i, s)| self.record(i, s, &mut rng))
            .collect::<Vec<_>>();
        Incident {
            id: "test".into(),
            start: frames.first().map_or_else(t0, |f| f.time),
            end: frames.last().map_or_else(t0, |f| f.time),
            kind: self.triggers.first().map_or(Kind::Manual, |t| t.kind),
            triggers: self.triggers.clone(),
            markers: self.markers.clone(),
            tags: IncidentTags {
                pixel_scale: self.pixel_scale,
                ..IncidentTags::default()
            },
            context: self.context.clone(),
            end_reason: self.end_reason,
            sensor_width: 1280,
            sensor_height: 960,
            frames,
            ..Incident::default()
        }
    }

    fn record(&self, i: usize, spec: &FrameSpec, rng: &mut DotnetRandom) -> IncidentFrameRecord {
        let (x0, y0, snr0) = FIELD[0];
        let lock = GuidePoint::new(x0 + spec.lock.0, y0 + spec.lock.1);
        let x_shift = spec.shift.0 + noise(rng, 0.1);
        let y_shift = spec.shift.1 + noise(rng, 0.1);
        let x = x0 + x_shift + spec.primary_offset.0;
        let y = y0 + y_shift + spec.primary_offset.1;
        let snr = snr0 * spec.transparency * spec.primary_factor * (1.0 + noise(rng, 0.04));
        let mass =
            snr0 * 500.0 * spec.transparency * spec.primary_mass_factor * (1.0 + noise(rng, 0.04));
        let hfd = 3.0 * spec.hfd_factor * (1.0 + noise(rng, 0.03));
        let measured = !spec.lost && !spec.estimated;
        let guiding = spec.calibration_direction.is_none();
        let primary = if measured {
            StarInfo {
                x,
                y,
                snr,
                mass,
                hfd,
                is_primary: true,
                used: true,
                weight: 1.0,
                reject_reason: None,
            }
        } else {
            StarInfo {
                x,
                y,
                snr: snr0,
                mass: snr0 * 500.0,
                hfd: 3.0,
                is_primary: true,
                used: false,
                weight: 0.0,
                reject_reason: Some("PrimaryLost".into()),
            }
        };
        let mut stars = vec![primary];
        if !spec.no_secondaries {
            stars.extend(self.secondaries(i, spec, rng));
        }
        let dx = (guiding && !spec.lost).then_some(x - lock.x);
        let dy = (guiding && !spec.lost).then_some(y - lock.y);
        IncidentFrameRecord {
            frame: frame_number(i),
            time: self.time_of(i),
            exposure_ms: 1500.0,
            state: spec.state,
            settling: spec.settling,
            dithering: spec.dithering,
            star_found: !spec.lost,
            primary_estimated: spec.estimated,
            lost_status: spec
                .lost
                .then(|| spec.lost_status.unwrap_or("Star lost - low SNR").into()),
            lock: guiding.then_some(lock),
            star: (!spec.lost).then_some(GuidePoint::new(x, y)),
            dx,
            dy,
            ra_distance_raw: dx,
            dec_distance_raw: dy,
            ra_duration_ms: spec.ra_ms,
            ra_direction: spec.ra_direction,
            ra_limited: spec.ra_limited,
            dec_duration_ms: spec.dec_ms,
            dec_direction: spec.dec_direction,
            snr: Some(if spec.estimated { snr0 } else { snr }),
            star_mass: Some(if spec.estimated { snr0 * 500.0 } else { mass }),
            hfd: measured.then_some(hfd),
            stars: if self.star_lists { stars } else { Vec::new() },
            mount: spec.mount,
            calibration_direction: spec.calibration_direction.map(str::to_owned),
            calibration_step: spec.calibration_step,
            ..IncidentFrameRecord::default()
        }
    }

    fn secondaries(&self, i: usize, s: &FrameSpec, rng: &mut DotnetRandom) -> Vec<StarInfo> {
        let stale = (s.lost && !s.fallback_rejected) || s.secondaries_stale;
        let previous = if s.secondaries_stale && i > 0 {
            &self.specs[i - 1]
        } else {
            s
        };
        FIELD[1..]
            .iter()
            .zip(s.secondary_factors)
            .map(|(&(x, y, snr), transparency)| {
                let factor = s.transparency * transparency * (1.0 + noise(rng, 0.04));
                let reason = if stale {
                    Some("NotMeasured")
                } else if snr * factor < 3.0 {
                    Some("Lost")
                } else {
                    s.fallback_rejected.then_some("FallbackRejected")
                };
                StarInfo {
                    x: x + previous.shift.0 + noise(rng, 0.1),
                    y: y + previous.shift.1 + noise(rng, 0.1),
                    snr: if stale { snr } else { snr * factor },
                    mass: snr * 500.0 * factor,
                    hfd: 3.0 * s.hfd_factor,
                    is_primary: false,
                    used: reason.is_none(),
                    weight: if reason.is_none() { 0.25 } else { 0.0 },
                    reject_reason: reason.map(str::to_owned),
                }
            })
            .collect()
    }
}

fn noise(rng: &mut DotnetRandom, amplitude: f64) -> f64 {
    ((rng.next_double() * 2.0) - 1.0) * amplitude
}

fn diagnose(b: &Builder) -> IncidentDiagnosis {
    let diagnosis = IncidentDiagnoser::diagnose(&b.build());
    assert_well_formed(&diagnosis);
    diagnosis
}

fn assert_well_formed(d: &IncidentDiagnosis) {
    assert!(d.message.starts_with("Likely"));
    assert_eq!(d.parameters, d.evidence.first().unwrap().parameters);
    assert!(
        d.evidence
            .iter()
            .all(|e| !e.message.trim().is_empty() && !e.code.trim().is_empty())
    );
}

fn evidence<'a>(d: &'a IncidentDiagnosis, code: &str) -> &'a IncidentEvidence {
    let all = d
        .evidence
        .iter()
        .filter(|e| e.code == code)
        .collect::<Vec<_>>();
    assert_eq!(all.len(), 1, "{code}: {d:?}");
    all[0]
}

fn p(params: &ParamMap, key: &str) -> f64 {
    params[key].as_f64().unwrap()
}

fn pe(d: &IncidentDiagnosis, code: &str, key: &str) -> f64 {
    p(&evidence(d, code).parameters, key)
}

fn approx(value: f64, expected: f64, tolerance: f64) {
    assert!(
        (value - expected).abs() <= tolerance,
        "{value} outside {expected} ± {tolerance}"
    );
}

fn clouds(fade: i32, lost: i32, recover: bool) -> Builder {
    let mut b = Builder::default();
    b.calm(40)
        .add(fade, |f, i| {
            f.transparency = 1.0 - (0.85 * f64::from(i + 1) / f64::from(fade));
        })
        .add(lost, |f, _| (f.lost, f.transparency) = (true, 0.1));
    b.mark(Kind::StarLost, 40 + usize::try_from(fade).unwrap());
    if recover {
        b.add(5, |f, i| f.transparency = 0.1 + (0.18 * f64::from(i + 1)))
            .calm(20);
    }
    b
}

fn periodic_spike(period: Option<f64>, spike_px: f64) -> Builder {
    let mut b = Builder::default();
    b.calm(30)
        .add(1, |f, _| f.shift.0 = spike_px)
        .add(5, |f, _| f.shift.0 = 0.0);
    b.mark(Kind::Spike, 30);
    let spike = b.time_of(30);
    b.context.worm_period_seconds = period;
    b.context.earlier_spikes = [-2000.0, -480.0 * 1.02, -960.0 * 0.99]
        .map(|s| offset(spike, s))
        .into();
    b
}

#[test]
fn camera_failure_incident_is_camera() {
    let mut b = Builder::default();
    b.calm(30);
    for error in [
        Error::CameraCaptureFailed,
        Error::CameraCaptureFailed,
        Error::CameraReconnecting,
    ] {
        b.trigger(Kind::CameraFailure, Some(error), None, None);
    }
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::Camera);
    assert_eq!(pe(&d, "cameraFailures", "count"), 3.0);
    assert_eq!(d.message, "Likely a camera problem: 3 capture failures.");
}

#[test]
fn frames_missing_around_the_trigger_are_a_camera_problem() {
    let mut b = Builder::default();
    b.calm(30).add(1, |f, _| f.time_seconds += 24.0).calm(5);
    b.mark(Kind::StarLost, 30);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::Camera);
    approx(pe(&d, "frameGap", "seconds"), 26.0, 0.1);
    assert_eq!(evidence(&d, "frameGap").frame, Some(frame_number(30)));
}

#[test]
fn frames_dropped_by_the_recorder_are_not_a_camera_problem() {
    let mut b = Builder::default();
    b.calm(30)
        .add(1, |f, _| f.time_seconds += 24.0)
        .calm(5)
        .marker(IncidentMarkerType::Gap, 29)
        .mark(Kind::Manual, 30);
    assert_ne!(diagnose(&b).cause, Cause::Camera);
}

#[test]
fn slewing_mount_is_mount_moved() {
    let mut b = Builder::default();
    b.calm(30)
        .add(3, |f, _| f.mount.as_mut().unwrap().is_slewing = true);
    b.trigger(Kind::MountPaused, Some(Error::MountSlewing), None, Some(30));
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::MountMoved);
    assert_eq!(d.evidence[0].code, "mountSlewing");
    assert_eq!(d.message, "Likely the mount moved: it was slewing.");
}

#[test]
fn pier_side_change_is_mount_moved() {
    let mut b = Builder::default();
    b.calm(20).add(1, |f, _| f.lost = true).add(10, |f, _| {
        f.mount.as_mut().unwrap().pier_side = PierSide::East;
    });
    b.mark(Kind::StarLost, 20);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::MountMoved);
    let e = evidence(&d, "pierSideChanged");
    assert_eq!(e.parameters["from"].as_str(), Some("West"));
    assert_eq!(e.parameters["to"].as_str(), Some("East"));
    assert_eq!(e.frame, Some(frame_number(21)));
}

#[test]
fn mount_alert_without_snapshots_is_mount_moved() {
    let mut b = Builder::default();
    b.add(20, |f, _| f.mount = None);
    b.trigger(Kind::MountPaused, Some(Error::MountTrackingOff), None, None);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::MountMoved);
    assert_eq!(d.evidence[0].code, "mountTrackingOff");
}

#[test]
fn parking_long_after_the_trigger_is_not_the_cause() {
    let mut b = Builder::default();
    b.calm(20)
        .add(10, |f, _| f.lost = true)
        .add(3, |f, _| f.mount.as_mut().unwrap().is_parked = true);
    b.mark(Kind::StarLost, 20);
    assert_ne!(diagnose(&b).cause, Cause::MountMoved);
}

#[test]
fn runaway_is_a_calibration_mismatch_on_its_axis() {
    let mut b = Builder::default();
    b.calm(30).trigger(
        Kind::Runaway,
        Some(Error::RunawayDetected),
        Some("Dec axis"),
        None,
    );
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::CalibrationMismatch);
    assert_eq!(d.evidence[0].code, "runaway");
    assert_eq!(d.parameters["axis"].as_str(), Some("dec"));
}

#[test]
fn dec_flip_correction_is_a_calibration_mismatch() {
    let mut b = Builder::default();
    b.calm(30).trigger(
        Kind::DecFlipCorrected,
        Some(Error::DecFlipCorrected),
        None,
        None,
    );
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::CalibrationMismatch);
    assert_eq!(d.evidence[0].code, "decFlipCorrected");
}

#[test]
fn error_growing_against_the_corrections_is_a_calibration_mismatch() {
    let errors = [0.8, 1.3, 2.1, 3.4, 5.5];
    let mut b = Builder::default();
    b.calm(30)
        .add(5, |f, i| {
            let e = errors[usize::try_from(i).unwrap()];
            f.shift.0 = e;
            f.ra(West, (0.7 * e / 0.005) as i32);
        })
        .end(Kind::Spike);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::CalibrationMismatch);
    let e = evidence(&d, "errorGrew");
    assert_eq!(p(&e.parameters, "frames"), 4.0);
    approx(p(&e.parameters, "fromPx"), 0.8, 0.2);
    approx(p(&e.parameters, "toPx"), 5.5, 0.2);
    assert_eq!(e.parameters["axis"].as_str(), Some("ra"));
}

#[test]
fn drift_the_corrections_keep_up_with_is_not_a_calibration_mismatch() {
    let mut e = 0.2;
    let mut b = Builder::default();
    b.calm(30)
        .add(8, |f, _| {
            f.shift.0 = e;
            f.ra(West, (0.5 * e / 0.005) as i32);
            e = e - (0.5 * e) + 2.0;
        })
        .end(Kind::Spike);
    assert_ne!(diagnose(&b).cause, Cause::CalibrationMismatch);
}

#[test]
fn mount_not_responding_with_pulses_that_moved_nothing() {
    let mut b = Builder::default();
    b.calm(30)
        .add(4, |f, i| {
            f.shift.0 = 5.0;
            if i < 3 {
                f.ra(West, 1000);
            }
        })
        .trigger(
            Kind::MountNotResponding,
            Some(Error::MountNotResponding),
            None,
            None,
        );
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::MountNotMoving);
    let e = evidence(&d, "pulsesWithoutMotion");
    assert_eq!(p(&e.parameters, "pulses"), 3.0);
    approx(p(&e.parameters, "expectedPx"), 15.0, 0.1);
    approx(p(&e.parameters, "movedPx"), 0.0, 0.6);
    let moved = d.message.strip_prefix("Likely the mount is not moving: 3 RA pulses should have moved the star 15 px, it moved ")
        .and_then(|s| s.strip_suffix(" px.")).unwrap();
    assert!(moved.parse::<f64>().is_ok());
    assert_eq!(e.parameters["axis"].as_str(), Some("ra"));
    assert_eq!(e.frame, Some(frame_number(30)));
}

#[test]
fn mount_not_responding_alert_alone_is_mount_not_moving() {
    let mut b = Builder::default();
    b.calm(10).trigger(
        Kind::MountNotResponding,
        Some(Error::MountNotResponding),
        None,
        None,
    );
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::MountNotMoving);
    assert_eq!(d.parameters["axis"].as_str(), Some("ra"));
    assert!(d.parameters["pulses"].is_null());
}

#[test]
fn calibration_steps_that_move_nothing_without_a_calibration_are_mount_not_moving() {
    let mut b = Builder {
        context: IncidentContext::default(),
        ..Builder::default()
    };
    b.add(8, |f, i| {
        f.calibrate("West", i + 1).ra(West, 800);
    })
    .trigger(
        Kind::CalibrationFailed,
        Some(Error::CalibrationFailedRaNoMove),
        None,
        None,
    );
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::MountNotMoving);
    let e = evidence(&d, "pulsesWithoutMotion");
    assert_eq!(p(&e.parameters, "pulses"), 7.0);
    approx(
        p(&e.parameters, "expectedPx"),
        7.0 * 800.0 * 0.5 * 15.041 * 20f64.to_radians().cos() / 1.5 / 1000.0,
        0.2,
    );
    assert!(p(&e.parameters, "movedPx") < 1.0);
    assert_eq!(e.parameters["axis"].as_str(), Some("ra"));
}

#[test]
fn calibration_steps_that_move_the_star_are_not_mount_not_moving() {
    let mut b = Builder {
        context: IncidentContext::default(),
        ..Builder::default()
    };
    b.add(8, |f, i| {
        f.calibrate("West", i + 1).ra(West, 800).shift.0 = -3.7 * f64::from(i);
    })
    .trigger(
        Kind::CalibrationFailed,
        Some(Error::CalibrationFailedStarLost),
        None,
        None,
    );
    assert_ne!(diagnose(&b).cause, Cause::MountNotMoving);
}

#[test]
fn large_pulses_that_bring_the_star_back_are_not_mount_not_moving() {
    let errors = [20.0, 15.5, 11.0, 6.5, 2.0, 0.5];
    let mut b = Builder::default();
    b.add(6, |f, i| {
        f.shift.0 = errors[usize::try_from(i).unwrap()];
        f.ra(West, if f.shift.0 > 3.0 { 1000 } else { 0 });
    })
    .calm(20)
    .end(Kind::Manual);
    assert_eq!(diagnose(&b).cause, Cause::Unclear);
}

#[test]
fn dec_pulses_absorbed_by_backlash_after_reversals_are_not_mount_not_moving() {
    let mut b = Builder::default();
    b.add(20, |f, _| f.shift.1 = 4.0)
        .add(6, |f, i| {
            f.dec(if i % 2 == 0 { North } else { South }, 1000);
        })
        .end(Kind::Manual);
    assert_eq!(diagnose(&b).cause, Cause::Unclear);
}

#[test]
fn small_pulses_are_not_judged() {
    let mut b = Builder::default();
    b.calm(20)
        .add(8, |f, _| {
            f.ra(West, 400);
        })
        .end(Kind::Manual);
    assert_ne!(diagnose(&b).cause, Cause::MountNotMoving);
}

#[test]
fn bump_moving_all_stars_together_is_a_field_jump() {
    let mut b = Builder::default();
    b.calm(30)
        .add(5, |f, _| f.shift = (6.0, -4.0))
        .mark(Kind::Spike, 30);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::FieldJump);
    let e = evidence(&d, "fieldJump");
    approx(p(&e.parameters, "jumpPx"), 7.2, 0.4);
    approx(p(&e.parameters, "jumpArcsec"), 10.8, 0.6);
    assert_eq!(p(&e.parameters, "stars"), 5.0);
    assert_eq!(e.frame, Some(frame_number(30)));
    assert!(d.message.starts_with("Likely a field jump"));
}

#[test]
fn jump_beyond_the_search_region_found_again_is_a_field_jump_not_clouds() {
    let mut b = Builder::default();
    b.calm(30)
        .add(2, |f, _| {
            f.lost = true;
            f.lost_status = Some("Star lost - low mass");
            f.primary_factor = 0.0;
        })
        .add(10, |f, _| f.shift = (14.0, 10.0))
        .mark(Kind::StarLost, 30);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::FieldJump);
    approx(pe(&d, "fieldJump", "jumpPx"), 17.2, 0.5);
}

#[test]
fn jump_with_the_secondaries_measured_only_after_the_corrections_is_a_field_jump() {
    let mut b = Builder::default();
    add_jump_with_late_secondaries(&mut b, false);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::FieldJump);
    let e = evidence(&d, "fieldJump");
    approx(p(&e.parameters, "jumpPx"), 14.8, 0.4);
    assert_eq!(p(&e.parameters, "stars"), 5.0);
    assert_eq!(e.frame, Some(frame_number(30)));
}

fn add_jump_with_late_secondaries(b: &mut Builder, brightness_changed: bool) {
    b.calm(30)
        .add(1, |f, _| {
            f.shift = (13.3, 6.4);
            f.secondaries_stale = true;
            if brightness_changed {
                f.primary_factor = 2.5;
                f.primary_mass_factor = 3.0;
            }
            f.ra(West, 1800).dec(South, 900);
        })
        .add(1, |f, _| {
            f.shift = (4.3, 1.9);
            f.no_secondaries = true;
            f.ra(West, 700).dec(South, 300);
        })
        .add(5, |f, _| f.shift = (0.8, 0.4))
        .mark(Kind::Spike, 30);
}

#[test]
fn jump_that_loses_the_star_for_long_is_a_field_jump() {
    let mut b = Builder::default();
    b.calm(30)
        .add(1, |f, _| {
            f.shift = (13.4, 6.5);
            f.lost = true;
            f.lost_status = Some("MassChange: Star lost - mass changed");
            f.primary_factor = 0.7;
            f.primary_mass_factor = 0.5;
            f.fallback_rejected = true;
        })
        .add(4, |f, _| {
            (f.lost, f.lost_status) = (true, Some("Error: Recovering"));
        })
        .add(1, |f, _| {
            f.shift = (13.8, 6.6);
            f.limited_ra(West, 2000).dec(South, 1300);
        })
        .add(1, |f, _| {
            (f.shift, f.secondaries_stale) = ((3.8, 0.1), true);
            f.ra(West, 760);
        })
        .add(20, |f, _| f.shift = (0.0, 0.0))
        .trigger(Kind::StarLost, Some(Error::StarLost), None, Some(30))
        .mark(Kind::Spike, 35);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::FieldJump);
    let e = evidence(&d, "fieldJump");
    approx(p(&e.parameters, "jumpPx"), 15.3, 0.4);
    assert_eq!(p(&e.parameters, "stars"), 5.0);
    assert_eq!(e.frame, Some(frame_number(30)));
    assert!(d.message.ends_with("the guide star was lost for 10 s."));
}

#[test]
fn star_lost_for_long_and_found_after_a_drift_is_not_a_field_jump() {
    let mut b = Builder::default();
    b.calm(30)
        .add(1, |f, _| {
            (
                f.lost,
                f.transparency,
                f.primary_factor,
                f.fallback_rejected,
            ) = (true, 0.3, 0.3, true);
        })
        .add(5, |f, i| {
            (f.lost, f.transparency, f.shift) =
                (true, 0.1, (0.7 * f64::from(i + 1), 0.35 * f64::from(i + 1)));
        })
        .add(20, |f, _| f.shift = (4.2, 2.1))
        .trigger(Kind::StarLost, Some(Error::StarLost), None, Some(30));
    assert_ne!(diagnose(&b).cause, Cause::FieldJump);
}

#[test]
fn star_lost_at_once_and_found_where_the_drift_took_it_is_not_a_field_jump() {
    let mut b = Builder::default();
    b.add(30, |f, _| {
        f.ra(West, 140);
    })
    .add(6, |f, _| (f.lost, f.primary_factor) = (true, 0.05))
    .add(1, |f, _| {
        (f.shift.0, f.secondaries_stale) = (4.9, true);
        f.ra(West, 980);
    })
    .add(20, |f, _| f.shift.0 = 0.0)
    .trigger(Kind::StarLost, Some(Error::StarLost), None, Some(30));
    assert_ne!(diagnose(&b).cause, Cause::FieldJump);
}

#[test]
fn primary_jumping_alone_while_the_secondaries_were_not_measured_is_not_a_field_jump() {
    let mut b = Builder::default();
    b.calm(30)
        .add(1, |f, _| {
            (f.primary_offset, f.secondaries_stale) = ((13.3, 6.4), true);
            f.ra(West, 1800).dec(South, 900);
        })
        .add(1, |f, _| {
            (f.shift, f.primary_offset, f.no_secondaries) = ((-9.0, -4.5), (13.3, 6.4), true);
            f.ra(West, 700).dec(South, 300);
        })
        .add(5, |f, _| {
            (f.shift, f.primary_offset) = ((-12.5, -6.0), (13.3, 6.4));
        })
        .mark(Kind::Spike, 30);
    assert_ne!(diagnose(&b).cause, Cause::FieldJump);
}

#[test]
fn jump_of_a_primary_whose_brightness_changed_is_the_guide_star_only() {
    let mut b = Builder::default();
    add_jump_with_late_secondaries(&mut b, true);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::GuideStarOnly);
    assert!(d.evidence.iter().any(|e| e.code == "massJump"));
}

#[test]
fn dither_is_not_a_field_jump() {
    let mut b = Builder::default();
    b.calm(30)
        .add(1, |f, _| {
            (f.dithering, f.lock.0, f.shift.0) = (true, 6.0, 6.0);
        })
        .add(5, |f, _| f.settling = true)
        .calm(10)
        .trigger(Kind::SettleTimeout, Some(Error::SettleTimeout), None, None);
    assert_ne!(diagnose(&b).cause, Cause::FieldJump);
}

#[test]
fn move_explained_by_a_large_pulse_is_not_a_field_jump() {
    let mut b = Builder::default();
    b.calm(30)
        .add(1, |f, _| {
            f.ra(West, 1500);
        })
        .add(5, |f, _| f.shift.0 = -7.5)
        .end(Kind::Manual);
    assert_ne!(diagnose(&b).cause, Cause::FieldJump);
}

#[test]
fn primary_jumping_alone_is_not_a_field_jump() {
    let mut b = Builder::default();
    b.calm(30)
        .add(1, |f, _| f.primary_offset = (5.0, 3.0))
        .calm(5)
        .mark(Kind::Spike, 30);
    assert_ne!(diagnose(&b).cause, Cause::FieldJump);
}

#[test]
fn stars_fading_together_and_coming_back_are_clouds() {
    let d = diagnose(&clouds(10, 30, true));
    assert_eq!(d.cause, Cause::Clouds);
    assert_eq!(pe(&d, "starsFaded", "stars"), 5.0);
    assert!(pe(&d, "starsFaded", "dropPercent") >= 75.0);
    assert!((8.0..=24.0).contains(&pe(&d, "starsFaded", "seconds")));
    assert!((55.0..=90.0).contains(&pe(&d, "recoveredAfter", "seconds")));
    let (percent, remainder) = d
        .message
        .strip_prefix("Likely clouds: all 5 stars faded by ")
        .unwrap()
        .split_once(" % within ")
        .unwrap();
    let (fade, recovery) = remainder
        .strip_suffix(" s.")
        .unwrap()
        .split_once(" s and came back after ")
        .unwrap();
    assert!(percent.parse::<u32>().is_ok());
    assert!(fade.parse::<f64>().is_ok());
    assert!(recovery.parse::<f64>().is_ok());
}

#[test]
fn stars_lost_to_clouds_for_good_are_clouds() {
    let mut b = clouds(10, 30, false);
    b.end_reason = IncidentEndReason::Stopped;
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::Clouds);
    assert!(!d.evidence.iter().any(|e| e.code == "recoveredAfter"));
    assert!(d.message.ends_with("and were lost."));
}

#[test]
fn one_faded_secondary_is_not_clouds() {
    let mut b = Builder::default();
    b.calm(30)
        .add(10, |f, i| {
            f.secondary_factors = [1.0, 1.0 - 0.09 * f64::from(i + 1), 1.0, 1.0];
        })
        .add(20, |f, _| f.secondary_factors = [1.0, 0.1, 1.0, 1.0])
        .mark(Kind::Manual, 40);
    assert_eq!(diagnose(&b).cause, Cause::Unclear);
}

#[test]
fn clouds_fading_in_30_s_beat_dew() {
    let mut b = Builder::default();
    b.calm(40)
        .add(15, |f, i| {
            (f.transparency, f.hfd_factor) = (
                1.0 - 0.06 * f64::from(i + 1),
                1.0 + 0.4 * f64::from(i + 1) / 15.0,
            );
        })
        .add(15, |f, _| (f.transparency, f.hfd_factor) = (0.1, 1.4))
        .calm(20)
        .mark(Kind::Spike, 56);
    assert_eq!(diagnose(&b).cause, Cause::Clouds);
}

#[test]
fn slow_fade_with_growing_stars_is_dew() {
    let mut b = Builder::default();
    b.add(100, |f, i| {
        (f.transparency, f.hfd_factor) = (
            1.0 - 0.5 * f64::from(i) / 99.0,
            1.0 + 0.45 * f64::from(i) / 99.0,
        );
    })
    .end(Kind::Spike);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::Dew);
    assert_eq!(pe(&d, "starsFadingSlowly", "stars"), 5.0);
    assert!((35.0..=60.0).contains(&pe(&d, "starsFadingSlowly", "dropPercent")));
    assert!((2.9..=3.3).contains(&pe(&d, "starsFadingSlowly", "minutes")));
    assert!((35.0..=50.0).contains(&pe(&d, "hfdGrew", "percent")));
}

#[test]
fn slow_fade_without_growing_stars_is_not_dew() {
    let mut b = Builder::default();
    b.add(100, |f, i| f.transparency = 1.0 - 0.5 * f64::from(i) / 99.0)
        .end(Kind::Spike);
    assert_eq!(diagnose(&b).cause, Cause::Unclear);
}

#[test]
fn primary_lost_while_the_secondaries_carry_on_is_the_guide_star_only() {
    let mut b = Builder::default();
    b.calm(30)
        .add(5, |f, _| f.estimated = true)
        .mark(Kind::StarLost, 30);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::GuideStarOnly);
    assert_eq!(pe(&d, "primaryOnly", "dropPercent"), 100.0);
    assert_eq!(pe(&d, "primaryOnly", "secondaries"), 4.0);
}

#[test]
fn saturated_primary_lost_is_the_guide_star_only() {
    let mut b = Builder::default();
    b.calm(30)
        .add(3, |f, _| {
            (f.lost, f.lost_status, f.primary_factor) = (true, Some("Star lost - saturated"), 1.5);
        })
        .mark(Kind::StarLost, 30);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::GuideStarOnly);
    assert!(d.evidence.iter().any(|e| e.code == "saturated"));
    assert!(d.message.contains("saturated"));
}

#[test]
fn hot_pixel_on_the_primary_is_a_mass_jump_of_the_guide_star_only() {
    let mut b = Builder::default();
    b.calm(30)
        .add(1, |f, _| {
            (f.primary_factor, f.primary_mass_factor, f.primary_offset.0) = (2.5, 3.0, 1.0);
        })
        .calm(5)
        .mark(Kind::Spike, 30);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::GuideStarOnly);
    approx(pe(&d, "massJump", "percent"), 200.0, 20.0);
    assert_eq!(pe(&d, "primaryOnly", "secondaries"), 4.0);
}

#[test]
fn primary_lost_with_nothing_known_about_the_secondaries_is_not_the_guide_star_only() {
    let mut b = Builder::default();
    b.calm(30)
        .add(5, |f, _| (f.lost, f.primary_factor) = (true, 0.05))
        .mark(Kind::StarLost, 30);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::Unclear);
    assert_eq!(
        evidence(&d, "starLost").parameters["status"].as_str(),
        Some("Star lost - low SNR")
    );
}

#[test]
fn drift_outrunning_limited_pulses_is_drift_too_fast() {
    let mut b = Builder::default();
    b.context.max_ra_duration_ms = 500;
    b.calm(30)
        .add(8, |f, i| {
            f.limited_ra(West, 500).shift.0 = 1.0 + 1.5 * f64::from(i);
        })
        .trigger(
            Kind::PulseLimited,
            Some(Error::PulseLimitReached),
            None,
            None,
        );
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::DriftTooFast);
    let e = evidence(&d, "driftToEdge");
    approx(p(&e.parameters, "percentOfRegion"), 77.0, 3.0);
    assert_eq!(p(&e.parameters, "frames"), 8.0);
    assert_eq!(e.parameters["axis"].as_str(), Some("ra"));
    assert_eq!(pe(&d, "pulsesLimited", "frames"), 8.0);
}

#[test]
fn slow_calm_drift_is_not_drift_too_fast() {
    let mut slow = Builder::default();
    slow.add(60, |f, i| {
        f.ra(West, 100).shift.0 = 0.2 + 0.18 * f64::from(i);
    })
    .end(Kind::Spike);
    assert_ne!(diagnose(&slow).cause, Cause::DriftTooFast);

    let mut near = Builder::default();
    near.context.max_ra_duration_ms = 500;
    near.calm(30)
        .add(8, |f, i| {
            f.limited_ra(West, 500).shift.0 = 1.0 + 0.6 * f64::from(i);
        })
        .trigger(
            Kind::PulseLimited,
            Some(Error::PulseLimitReached),
            None,
            None,
        );
    assert_ne!(diagnose(&near).cause, Cause::DriftTooFast);
}

#[test]
fn spike_repeating_with_the_worm_period_is_periodic() {
    let d = diagnose(&periodic_spike(Some(480.0), 2.0));
    assert_eq!(d.cause, Cause::PeriodicSpike);
    assert_eq!(pe(&d, "spikeRepeats", "count"), 2.0);
    assert_eq!(pe(&d, "spikeRepeats", "periodSeconds"), 480.0);
    approx(pe(&d, "spike", "errorArcsec"), 3.0, 0.3);
}

#[test]
fn spike_without_a_worm_period_is_unclear() {
    let d = diagnose(&periodic_spike(None, 2.0));
    assert_eq!(d.cause, Cause::Unclear);
    assert_eq!(d.evidence[0].code, "spike");
    approx(p(&d.parameters, "errorArcsec"), 3.0, 0.3);
    assert!(p(&d.parameters, "rmsArcsec") < 0.5);
    assert!(
        d.evidence
            .iter()
            .any(|e| e.code == "trigger" && e.parameters["kind"].as_str() == Some("Spike"))
    );
}

#[test]
fn spikes_off_the_worm_period_are_not_periodic() {
    let mut b = periodic_spike(Some(480.0), 2.0);
    let spike = b.time_of(30);
    b.context.earlier_spikes = vec![offset(spike, -400.0), offset(spike, -700.0)];
    assert_eq!(diagnose(&b).cause, Cause::Unclear);
}

#[test]
fn camera_beats_mount_moved() {
    let mut b = Builder::default();
    b.calm(20)
        .add(3, |f, _| f.mount.as_mut().unwrap().is_slewing = true)
        .trigger(
            Kind::CameraFailure,
            Some(Error::CameraFailed),
            None,
            Some(20),
        );
    assert_eq!(diagnose(&b).cause, Cause::Camera);
}

#[test]
fn mount_moved_beats_field_jump() {
    let mut b = Builder::default();
    b.calm(30)
        .add(5, |f, _| {
            f.shift = (6.0, -4.0);
            f.mount.as_mut().unwrap().is_slewing = true;
        })
        .mark(Kind::Spike, 30);
    assert_eq!(diagnose(&b).cause, Cause::MountMoved);
}

#[test]
fn runaway_beats_drift_too_fast_and_mount_not_moving() {
    let mut b = Builder::default();
    b.calm(30)
        .add(8, |f, i| {
            f.limited_ra(West, 2000).shift.0 = 1.0 + 1.5 * f64::from(i);
        })
        .trigger(
            Kind::Runaway,
            Some(Error::RunawayDetected),
            Some("Ra axis"),
            None,
        );
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::CalibrationMismatch);
    assert_eq!(d.parameters["axis"].as_str(), Some("ra"));
}

#[test]
fn field_jump_beats_periodic_spike() {
    assert_eq!(
        diagnose(&periodic_spike(Some(480.0), 6.0)).cause,
        Cause::FieldJump
    );
}

#[test]
fn empty_incident_is_unclear() {
    let d = diagnose(&Builder::default());
    assert_eq!(d.cause, Cause::Unclear);
    evidence(&d, "trigger");
}

#[test]
fn very_short_incident_is_unclear() {
    let mut b = Builder::default();
    b.add(1, |f, _| f.lost = true).end(Kind::StarLost);
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::Unclear);
    assert_eq!(d.evidence[0].code, "starLost");
}

#[test]
fn no_calibration_and_no_mount_still_diagnose() {
    let mut b = clouds(10, 20, true);
    b.context = IncidentContext::default();
    for f in &mut b.specs {
        f.mount = None;
    }
    assert_eq!(diagnose(&b).cause, Cause::Clouds);

    let mut pulses = Builder {
        context: IncidentContext::default(),
        pixel_scale: 0.0,
        ..Builder::default()
    };
    pulses
        .add(10, |f, _| {
            f.ra(West, 1500);
        })
        .add(5, |f, _| f.shift.0 = 8.0)
        .mark(Kind::Spike, 10);
    for f in &mut pulses.specs {
        f.mount = None;
    }
    assert_eq!(diagnose(&pulses).cause, Cause::Unclear);
}

#[test]
fn telemetry_only_incident_uses_the_frame_values() {
    let mut b = clouds(10, 20, true);
    b.star_lists = false;
    let d = diagnose(&b);
    assert_eq!(d.cause, Cause::Clouds);
    assert_eq!(pe(&d, "starsFaded", "stars"), 1.0);
    assert!(
        d.message
            .starts_with("Likely clouds: the guide star faded by")
    );
    assert!(
        evidence(&d, "recoveredAfter")
            .message
            .starts_with("The guide star came back")
    );
}

#[test]
fn missing_lists_and_values_do_not_throw() {
    let mut b = Builder::default();
    b.calm(20);
    let mut document = serde_json::to_value(b.build()).unwrap();
    for f in document["frames"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .step_by(3)
    {
        f["stars"] = serde_json::Value::Null;
        f["mount"] = serde_json::Value::Null;
        f["snr"] = "NaN".into();
        f["lock"] = serde_json::Value::Null;
    }
    for field in ["triggers", "markers", "context", "tags"] {
        document[field] = serde_json::Value::Null;
    }
    let incident: Incident = serde_json::from_value(document).unwrap();
    assert_well_formed(&IncidentDiagnoser::diagnose(&incident));
}
