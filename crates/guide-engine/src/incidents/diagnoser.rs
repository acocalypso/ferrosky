// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Incidents/IncidentDiagnoser.cs

//! Likely cause of a recorded incident (C# `IncidentDiagnoser`).
//!
//! Names the likely cause from the incident's telemetry with the rules of `docs/INCIDENTS.md` §1
//! "Diagnosis" in their order (the first match wins, else [`IncidentCause::Unclear`]). Pure: the
//! result depends only on the incident.
//!
//! Every result is worded as "likely" and carries evidence items (a code, parameters for
//! localisation and the frame they point at); the diagnosis-level parameters repeat those of the
//! first (main) evidence item. Frames of deliberate moves (settling, dithering, Coach
//! measurements, calibration steps) are left out wherever such a move would look like the fault.
//!
//! Indices are C# `int`s with `-1` for "none", as in the source.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "C# int indices with -1 sentinels, converted at the list access"
)]

use std::borrow::Cow;
use std::cell::OnceCell;

use super::model::{
    Incident, IncidentCause, IncidentContext, IncidentDiagnosis, IncidentEvidence,
    IncidentFrameRecord, IncidentKind, IncidentMarker, IncidentMarkerType, IncidentTrigger,
};
use crate::calibration::mount_transform::MountTransform;
use crate::coach::findings::format_custom;
use crate::core::clock::Time;
use crate::core::directions::{GuideAxis, GuideDirection, PierSide};
use crate::core::guide_point::GuidePoint;
use crate::core::param_value::{ParamMap, ParamValue};
use crate::core::sidereal;
use crate::guiding::events::StarInfo;
use crate::guiding::guide_errors::GuideErrorCode;
use crate::guiding::state::GuiderState;
use crate::multi_star::types::TrackedStarStatus;

// general
const LOOKAHEAD_FRAMES: i32 = 3; // frames after the trigger that still show its cause: the mount snapshot precedes the exposure, a jumped star is found again
const CAUSE_WINDOW_SECONDS: f64 = 30.0; // camera failures, frame gaps and the deepest point of a fade this close to the first trigger belong to it
const LOOKBACK_SECONDS: f64 = 120.0; // the brightness before a fade is looked for up to 2 minutes back (the recorder's PreSeconds)
const LOCK_TOLERANCE_PX: f64 = 0.01; // lock positions are set exactly: any change is a dither or a new lock

// camera
const FRAME_GAP_FACTOR: f64 = 3.0; // a frame 3× later than the usual cadence is missing, not jitter
const FRAME_GAP_MIN_SECONDS: f64 = 5.0; // ... and at least 5 s late: slow downloads and processing stay below that

// calibration mismatch
const ERROR_GREW_STEPS: i32 = 4; // "the error grew over ≥ 4 frames"
const ERROR_GREW_MIN_PX: f64 = 3.0; // the runaway detector's minimum error: smaller growth is seeing
const ERROR_GREW_FACTOR: f64 = 2.0; // the error at least doubled
const ERROR_GREW_ACCELERATION: f64 = 1.3; // wrong-sign pulses add to the error, so it grows faster and faster; a drift grows it evenly or slower
const ERROR_GREW_CORRECTION_SHARE: f64 = 0.75; // the error grew by at least 3/4 of what the pulses should have removed: they pushed instead of pulled

// mount not moving
const NO_MOTION_PULSES: i32 = 3; // SafetySettings.NotRespondingPulses
const NO_MOTION_MIN_EXPECTED_PX: f64 = 3.0; // SafetySettings.NotRespondingMinExpectedPx: smaller pulses drown in seeing
const NO_MOTION_FRACTION: f64 = 0.25; // SafetySettings.NotRespondingFraction
const DEC_BACKLASH_PULSES: i32 = 2; // extra Dec pulses: backlash can swallow the first pulses after a reversal
const SEEING_PX: f64 = 1.0; // the direction of a smaller star motion means nothing (seeing)

// field jump
const JUMP_MIN_PX: f64 = 3.0; // smaller moves are seeing or wind shake
const JUMP_REGION_FRACTION: f64 = 1.0 / 3.0; // ... or a third of the search region when that is smaller
const JUMP_TOLERANCE_PX: f64 = 1.5; // secondaries within 1.5 px of the primary's move moved with it
const JUMP_MIN_SECONDARIES: i32 = 2; // two other stars rule out a hot pixel or a neighbour star
const JUMP_MAX_LOST_FRAMES: i32 = 10; // a jump loses the star (beyond its search box, or smeared by a jump during the exposure) until the guider finds it again
const JUMP_MAX_LOST_SECONDS: f64 = 30.0; // ... within the reacquire's full-frame searches, which start after 10 s
const JUMP_SHORT_LOSS_FRAMES: i32 = 3; // secondaries measured when the star is back only count after a short loss: a longer one can hide a drift
const JUMP_RECHECK_FRAMES: i32 = 8; // PHD2 skips the secondaries after a large primary move; they are measured again once the (max-length) corrections brought the star back
const JUMP_DRIFT_FACTOR: f64 = 3.0; // a jump moves the field at least 3× farther than the drift the corrections before a loss fought would in that time
const JUMP_RATE_TOLERANCE: f64 = 0.15; // calibrated rates are good to about 15 %, so is the predicted motion of the pulses

// clouds
const FADE_FRACTION: f64 = 0.5; // "fell by ≥ 50 %"
const CLOUDS_MAX_FADE_SECONDS: f64 = 60.0; // clouds dim the field within a minute; slower fades are dew or haze
const UNDIMMED_FRACTION: f64 = 0.8; // within 20 % of the peak the fade has not started (SNR scatters by 10-20 % per frame)
const TROUGH_FRACTION: f64 = 0.1; // the fade ends where the brightness is within 10 % (of the drop) of its deepest point
const RECOVERED_FRACTION: f64 = 0.7; // back to 70 % of the brightness before the fade counts as recovered
const TOTAL_LOSS_FRACTION: f64 = 0.9; // a 90 % drop leaves nothing to guide on

// dew
const DEW_WINDOW_FRAMES: usize = 5; // frames whose median gives the brightness and HFD at the start and at the end
const DEW_MIN_FADE: f64 = 0.25; // every star at least 25 % fainter
const DEW_HFD_GROWTH: f64 = 0.3; // "HFD grows by ≥ 30 %"
const DEW_MIN_SECONDS: f64 = 60.0; // "over minutes"

// guide star only
const REFERENCE_FRAMES: usize = 10; // frames before the event that give a star's normal brightness
const GUIDE_STAR_LOOKBACK_FRAMES: i32 = 3; // frames before the trigger in which the primary's trouble may have started
const PRIMARY_CHANGE_FRACTION: f64 = 0.5; // the primary's SNR or mass changed by ≥ 50 %
const SECONDARY_NORMAL_FRACTION: f64 = 0.3; // a secondary within ±30 % of its brightness stayed normal
const SECONDARY_NORMAL_SHARE: f64 = 2.0 / 3.0; // ... and at least two thirds of them did (a faint one may flicker)

// drift too fast
const DRIFT_REGION_FRACTION: f64 = 0.7; // "≥ 70 % of the search region"
const DRIFT_MIN_FRAMES: i32 = 5; // "over ≥ 5 frames"
const DRIFT_NOISE_PX: f64 = 0.3; // a step back by less than this is centroid noise, not the end of the drift

// periodic spike
const PERIOD_TOLERANCE: f64 = 0.05; // "within ±5 %" of the multiple
const MAX_PERIOD_MULTIPLE: i32 = 3; // "whole multiples (1-3)"
const MIN_EARLIER_SPIKES: i32 = 2; // "≥ 2 earlier spikes"
const SPIKE_RMS_FRAMES: usize = 50; // IncidentSettings.SpikeWindow

const AXES: [GuideAxis; 2] = [GuideAxis::Ra, GuideAxis::Dec];
const WORD_SEPARATORS: [char; 9] = [' ', ',', '.', ':', ';', '(', ')', '-', '/'];

/// Message and summary part of a mount state evidence code (C# `MountStates`).
fn mount_state(code: &str) -> (&'static str, &'static str) {
    match code {
        "mountSlewing" => ("The mount reported slewing.", "it was slewing"),
        "mountTrackingOff" => ("The mount reported tracking off.", "tracking was off"),
        "mountParked" => ("The mount reported parked.", "it was parked"),
        "mountDisconnected" => ("The mount was disconnected.", "it was disconnected"),
        _ => ("", ""),
    }
}

/// Names the likely cause of a recorded incident (C# `internal static class
/// IncidentDiagnoser`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncidentDiagnoser {}

impl IncidentDiagnoser {
    /// Diagnoses an incident. Incomplete telemetry (no stars, no mount, no calibration, few
    /// frames) never fails.
    #[must_use]
    pub fn diagnose(incident: &Incident) -> IncidentDiagnosis {
        let a = Analysis::new(incident);
        camera(&a)
            .or_else(|| mount_moved(&a))
            .or_else(|| calibration_mismatch(&a))
            .or_else(|| mount_not_moving(&a))
            .or_else(|| field_jump(&a))
            .or_else(|| clouds(&a))
            .or_else(|| dew(&a))
            .or_else(|| guide_star_only(&a))
            .or_else(|| drift_too_fast(&a))
            .or_else(|| periodic_spike(&a))
            .unwrap_or_else(|| unclear(&a))
    }
}

/// `(a - b).TotalSeconds`.
fn secs(a: Time, b: Time) -> f64 {
    a.duration_since(b).as_secs_f64()
}

fn len_i32(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

// Camera: a camera-failure incident, camera failures next to the first trigger, or frames
// missing around it.
fn camera(a: &Analysis<'_>) -> Option<IncidentDiagnosis> {
    let camera_incident = a.incident.kind == IncidentKind::CameraFailure;
    let failures: Vec<&IncidentTrigger> = a
        .triggers
        .iter()
        .filter(|t| {
            is_camera_trigger(t)
                && (camera_incident || secs(t.time, a.trigger_time).abs() <= CAUSE_WINDOW_SECONDS)
        })
        .collect();
    let gap = frame_gap(a);
    if !camera_incident && failures.is_empty() && gap.is_none() {
        return None;
    }

    let mut evidence = Vec::new();
    let mut parts = Vec::new();
    if camera_incident || !failures.is_empty() {
        let count = 1.max(len_i32(failures.len()));
        let text = if count == 1 {
            "a capture failure".to_owned()
        } else {
            format!("{count} capture failures")
        };
        evidence.push(ev(
            "cameraFailures",
            format!("The camera reported {text}."),
            if failures.is_empty() {
                a.trigger_frame()
            } else {
                failures[0].frame
            },
            &[("count", count.into())],
        ));
        parts.push(text);
    }

    if let Some((seconds, frame)) = gap {
        evidence.push(ev(
            "frameGap",
            format!("No frame arrived for {} s.", f1(seconds)),
            Some(frame),
            &[("seconds", r1(seconds).into())],
        ));
        parts.push(format!("no frame for {} s", f1(seconds)));
    }

    Some(result(
        IncidentCause::Camera,
        format!("Likely a camera problem: {}.", join_and(&parts)),
        evidence,
    ))
}

fn is_camera_trigger(t: &IncidentTrigger) -> bool {
    t.kind == IncidentKind::CameraFailure
        || matches!(
            t.code,
            Some(
                GuideErrorCode::CameraCaptureFailed
                    | GuideErrorCode::CameraReconnecting
                    | GuideErrorCode::CameraFailed
            )
        )
}

/// The longest pause between two frames around the first trigger that is far beyond the usual
/// cadence.
fn frame_gap(a: &Analysis<'_>) -> Option<(f64, i64)> {
    let fr = &a.frames;
    let mut intervals = Vec::new();
    for i in 1..fr.len() {
        let dt = secs(fr[i].time, fr[i - 1].time);
        if dt > 0.0 {
            intervals.push(dt);
        }
    }

    if intervals.len() < 2 {
        return None;
    }

    let usual = median(&mut intervals);
    let limit = (FRAME_GAP_FACTOR * usual).max(usual + FRAME_GAP_MIN_SECONDS);
    let mut best: Option<(f64, i64)> = None;
    for i in 1..fr.len() {
        let p = fr[i - 1];
        let c = fr[i];
        let dt = secs(c.time, p.time);
        if dt <= limit
            || secs(c.time, a.trigger_time) < -CAUSE_WINDOW_SECONDS
            || secs(p.time, a.trigger_time) > CAUSE_WINDOW_SECONDS
        {
            continue;
        }

        // the recorder dropped these frames on purpose (a long calibration's middle, the gaps of
        // an ongoing incident), or calibration ended and guiding started
        let dropped = a.markers.iter().any(|m| {
            m.marker_type == IncidentMarkerType::Gap
                && ((m.time >= p.time && m.time <= c.time)
                    || m.frame.is_some_and(|n| n >= p.frame && n <= c.frame))
        });
        if dropped || (p.state == GuiderState::Calibrating) != (c.state == GuiderState::Calibrating)
        {
            continue;
        }

        if best.is_none_or(|b| dt > b.0) {
            best = Some((dt, c.frame));
        }
    }

    best
}

/// The evidence and summary parts of [`mount_moved`] (C# local function `Add`).
#[derive(Default)]
struct Findings {
    evidence: Vec<IncidentEvidence>,
    parts: Vec<String>,
}

impl Findings {
    fn add(
        &mut self,
        code: &str,
        frame: Option<i64>,
        message: Option<String>,
        part: Option<String>,
        parameters: &[(&str, ParamValue)],
    ) {
        if self.evidence.iter().any(|e| e.code == code) {
            return;
        }

        let known = mount_state(code);
        self.evidence.push(ev(
            code,
            message.unwrap_or_else(|| known.0.to_owned()),
            frame,
            parameters,
        ));
        self.parts.push(part.unwrap_or_else(|| known.1.to_owned()));
    }
}

// MountMoved: the mount snapshots (or the guider's mount alerts) up to the trigger show a slew,
// tracking off, park, disconnect or a pier side change.
fn mount_moved(a: &Analysis<'_>) -> Option<IncidentDiagnosis> {
    let mut found = Findings::default();
    let mut side = PierSide::Unknown;
    for i in 0..=a.window_end {
        let f = a.fr(i);

        // INDI drivers can report "slewing" for seconds after the Coach's large measurement
        // pulses
        let Some(m) = f.mount.as_ref() else {
            continue;
        };
        if f.coach_measurement {
            continue;
        }

        if !m.is_connected {
            found.add("mountDisconnected", Some(f.frame), None, None, &[]);
            continue;
        }

        if m.is_parked {
            found.add("mountParked", Some(f.frame), None, None, &[]);
        }

        if m.is_slewing || m.is_homing {
            found.add("mountSlewing", Some(f.frame), None, None, &[]);
        }

        if !m.is_tracking {
            found.add("mountTrackingOff", Some(f.frame), None, None, &[]);
        }

        if m.pier_side == PierSide::Unknown {
            continue;
        }

        if side != PierSide::Unknown && m.pier_side != side {
            found.add(
                "pierSideChanged",
                Some(f.frame),
                Some(format!(
                    "The pier side changed from {side:?} to {:?}.",
                    m.pier_side
                )),
                Some(format!(
                    "the pier side changed from {side:?} to {:?}",
                    m.pier_side
                )),
                &[
                    ("from", format!("{side:?}").into()),
                    ("to", format!("{:?}", m.pier_side).into()),
                ],
            );
        }

        side = m.pier_side;
    }

    // the guider's own reading of the mount state, for telemetry without snapshots
    for t in a.triggers.iter().filter(|t| a.in_window(t)) {
        let code = match t.code {
            Some(GuideErrorCode::MountSlewing) => Some("mountSlewing"),
            Some(GuideErrorCode::MountParked) => Some("mountParked"),
            Some(GuideErrorCode::MountTrackingOff) => Some("mountTrackingOff"),
            Some(GuideErrorCode::MountDisconnected) => Some("mountDisconnected"),
            _ => None,
        };
        if let Some(code) = code {
            found.add(code, t.frame, None, None, &[]);
        }
    }

    if found.evidence.is_empty() {
        return None;
    }

    Some(result(
        IncidentCause::MountMoved,
        format!("Likely the mount moved: {}.", join_and(&found.parts)),
        found.evidence,
    ))
}

// CalibrationMismatch: a runaway or a Dec-flip correction, or the error grew over ≥ 4 frames
// while pulses were sent against it.
fn calibration_mismatch(a: &Analysis<'_>) -> Option<IncidentDiagnosis> {
    let runaway = a.triggers.iter().find(|t| {
        t.kind == IncidentKind::Runaway || t.code == Some(GuideErrorCode::RunawayDetected)
    });
    let dec_flip = a.triggers.iter().find(|t| {
        t.kind == IncidentKind::DecFlipCorrected || t.code == Some(GuideErrorCode::DecFlipCorrected)
    });

    // with such a trigger the whole incident may show the growth (a runaway stops guiding at the
    // end of it)
    let grew = error_grew(
        a,
        if runaway.is_some() || dec_flip.is_some() {
            a.count() - 1
        } else {
            a.window_end
        },
    );
    if runaway.is_none() && dec_flip.is_none() && grew.is_none() {
        return None;
    }

    let mut evidence = Vec::new();
    let mut parts = Vec::new();
    if let Some(runaway) = runaway {
        let axis = axis_from_text(runaway.detail.as_deref())
            .or_else(|| axis_from_text(Some(&runaway.message)))
            .or(grew.as_ref().map(|g| g.axis));
        let text = match axis {
            Some(x) => format!("runaway guiding in {}", axis_label(x)),
            None => "runaway guiding".to_owned(),
        };
        evidence.push(ev(
            "runaway",
            format!("The guider detected {text}."),
            runaway.frame,
            &[("axis", axis.map(axis_name).into())],
        ));
        parts.push(text);
    }

    if let Some(dec_flip) = dec_flip {
        evidence.push(ev(
            "decFlipCorrected",
            "Dec corrections made the error grow after the meridian flip; the guider inverted Dec."
                .to_owned(),
            dec_flip.frame,
            &[],
        ));
        parts.push("the Dec direction was wrong after the meridian flip".to_owned());
    }

    if let Some(g) = grew {
        let text = format!(
            "the {} error grew from {} to {} px over {} frames while corrections were sent against it",
            axis_label(g.axis),
            f1(g.from_px),
            f1(g.to_px),
            g.steps
        );
        evidence.push(ev(
            "errorGrew",
            sentence(&text),
            Some(g.frame),
            &[
                ("frames", g.steps.into()),
                ("fromPx", r1(g.from_px).into()),
                ("toPx", r1(g.to_px).into()),
                ("axis", axis_name(g.axis).into()),
            ],
        ));
        parts.push(text);
    }

    Some(result(
        IncidentCause::CalibrationMismatch,
        format!("Likely a calibration mismatch: {}.", join_and(&parts)),
        evidence,
    ))
}

struct Growth {
    axis: GuideAxis,
    steps: i32,
    from_px: f64,
    to_px: f64,
    frame: i64,
}

/// The largest run of guide frames in which an axis error grew at every frame with unchanged
/// sign although each frame sent an unlimited pulse against it (limited pulses are a drift the
/// guider cannot keep up with, see `DriftTooFast`).
fn error_grew(a: &Analysis<'_>, end: i32) -> Option<Growth> {
    let mut best: Option<Growth> = None;
    for axis in AXES {
        let mut start = -1;
        let mut correction = 0.0;
        for i in 0..=end {
            let Some(e) = a.guide_error(a.fr(i), axis) else {
                start = -1;
                continue;
            };

            let expected = if start < 0 {
                None
            } else {
                grew_against_pulse(a, a.fr(i - 1), a.fr(i), axis)
            };
            let Some(expected) = expected else {
                start = i;
                correction = 0.0;
                continue;
            };

            correction += expected;
            let steps = i - start;
            if steps < ERROR_GREW_STEPS {
                continue;
            }

            let from = a.ge(a.fr(start), axis).abs();
            let to = e.abs();
            let early = a.ge(a.fr(start + 2), axis).abs() - from;
            let late = to - a.ge(a.fr(i - 2), axis).abs();
            let pushed =
                correction.is_nan() || to - from >= ERROR_GREW_CORRECTION_SHARE * correction;
            if to >= ERROR_GREW_MIN_PX
                && to >= ERROR_GREW_FACTOR * from
                && late >= ERROR_GREW_ACCELERATION * early
                && pushed
                && best.as_ref().is_none_or(|b| to > b.to_px)
            {
                best = Some(Growth {
                    axis,
                    steps,
                    from_px: from,
                    to_px: to,
                    frame: a.fr(start).frame,
                });
            }
        }
    }

    best
}

/// The error of `f` grew from `p` with the same sign, and `p` sent an unlimited pulse against
/// it: `Some(expected correction of that pulse, px)` (NaN when unknown), else `None`.
fn grew_against_pulse(
    a: &Analysis<'_>,
    p: &IncidentFrameRecord,
    f: &IncidentFrameRecord,
    axis: GuideAxis,
) -> Option<f64> {
    let ep = a.ge(p, axis);
    let e = a.ge(f, axis);
    let (ms, direction, limited) = pulse(p, axis);
    let max_ms = a.max_duration_ms(axis);
    if ep == 0.0
        || sign(e) != sign(ep)
        || e.abs() <= ep.abs()
        || !same_lock(p, f)
        || ms <= 0
        || limited
        || (max_ms > 0 && ms >= max_ms)
        || direction != Some(against(ep, axis))
    {
        return None;
    }

    Some(expected_change(ms, direction, a.rate(axis, p)).map_or(f64::NAN, f64::abs))
}

// MountNotMoving: MountNotResponding, or ≥ 3 pulses whose expected motion (duration × rate) is
// ≥ 3 px but the star moved < 25 % of it. Calibration steps are judged per run of steps in one
// direction.
fn mount_not_moving(a: &Analysis<'_>) -> Option<IncidentDiagnosis> {
    let trigger = a.triggers.iter().find(|t| {
        t.kind == IncidentKind::MountNotResponding
            || t.code == Some(GuideErrorCode::MountNotResponding)
    });
    let end = match trigger {
        None => a.window_end,
        Some(t) => (a.count() - 1).min(a.window_end.max(a.index_of(t) + LOOKAHEAD_FRAMES)),
    };
    let run =
        guide_pulses_without_motion(a, end).or_else(|| calibration_steps_without_motion(a, end));
    if let Some(r) = run {
        let moved = if r.moved_px <= -SEEING_PX {
            format!("{} px the other way", f1(-r.moved_px))
        } else {
            format!("{} px", f1(r.moved_px.abs()))
        };
        let text = format!(
            "{} {} pulses should have moved the star {} px, it moved {moved}",
            r.pulses,
            axis_label(r.axis),
            f1(r.expected_px)
        );
        let evidence = ev(
            "pulsesWithoutMotion",
            sentence(&text),
            Some(r.frame),
            &[
                ("pulses", r.pulses.into()),
                ("expectedPx", r1(r.expected_px).into()),
                ("movedPx", r1(r.moved_px).into()),
                ("axis", axis_name(r.axis).into()),
            ],
        );
        return Some(result(
            IncidentCause::MountNotMoving,
            format!("Likely the mount is not moving: {text}."),
            vec![evidence],
        ));
    }

    let trigger = trigger?;

    // the guider judges RA pulses only (Dec pulses may be absorbed by backlash); the frames did
    // not show the pulses
    let from_trigger = ev(
        "pulsesWithoutMotion",
        "The mount did not respond to RA corrections.".to_owned(),
        trigger.frame,
        &[
            ("pulses", ParamValue::Null),
            ("expectedPx", ParamValue::Null),
            ("movedPx", ParamValue::Null),
            ("axis", axis_name(GuideAxis::Ra).into()),
        ],
    );
    Some(result(
        IncidentCause::MountNotMoving,
        "Likely the mount is not moving: it did not respond to RA corrections.".to_owned(),
        vec![from_trigger],
    ))
}

struct NoMotion {
    axis: GuideAxis,
    pulses: i32,
    expected_px: f64,
    moved_px: f64,
    frame: i64,
}

/// The longest run of large guide pulses on an axis that did not move the star (the pulse sent
/// after frame i shows in frame i+1). Like the guider's monitor, small pulses and frames without
/// a pulse don't break a run, a pulse that moved the star does; a Dec reversal also starts over
/// (backlash).
fn guide_pulses_without_motion(a: &Analysis<'_>, end: i32) -> Option<NoMotion> {
    // guide frames with a measured star; dithers and Coach measurements move the lock or the star
    // on purpose
    fn judgeable(f: &IncidentFrameRecord) -> bool {
        measured(f) && !f.dithering && !f.coach_measurement && f.calibration_direction.is_none()
    }

    let mut best: Option<NoMotion> = None;
    for axis in AXES {
        let needed = if axis == GuideAxis::Ra {
            NO_MOTION_PULSES
        } else {
            NO_MOTION_PULSES + DEC_BACKLASH_PULSES
        };
        let mut count = 0;
        let mut expected_sum = 0.0;
        let mut moved_sum = 0.0;
        let mut first = 0;
        let mut run_direction: Option<GuideDirection> = None;
        for i in 0..end {
            let f = a.fr(i);
            let g = a.fr(i + 1);
            if !judgeable(f) || !judgeable(g) {
                continue;
            }

            let (ms, direction, _) = pulse(f, axis);
            let Some(expected) = expected_change(ms, direction, a.rate(axis, f)) else {
                continue;
            };
            if expected.abs() < NO_MOTION_MIN_EXPECTED_PX {
                continue;
            }
            let Some(motion) = a.axis_motion(f, g, axis) else {
                continue;
            };

            let along = motion * f64::from(sign(expected));
            let reversal =
                axis == GuideAxis::Dec && run_direction.is_some() && direction != run_direction;
            let moved = along >= NO_MOTION_FRACTION * expected.abs();
            if reversal || moved {
                count = 0;
                expected_sum = 0.0;
                moved_sum = 0.0;
                run_direction = None;
            }

            if moved {
                continue;
            }

            if count == 0 {
                first = f.frame;
                run_direction = direction;
            }

            count += 1;
            expected_sum += expected.abs();
            moved_sum += along;
            if count >= needed && best.as_ref().is_none_or(|b| count > b.pulses) {
                best = Some(NoMotion {
                    axis,
                    pulses: count,
                    expected_px: expected_sum,
                    moved_px: moved_sum,
                    frame: first,
                });
            }
        }
    }

    best
}

/// Calibration: a run of ≥ 3 steps in one direction whose summed expected motion is ≥ 3 px
/// while the star moved less than 25 % of it in any direction (single steps are often below
/// 3 px; the axis angles of an earlier calibration may no longer apply). Backlash-clearing steps
/// are not expected to move the star.
fn calibration_steps_without_motion(a: &Analysis<'_>, end: i32) -> Option<NoMotion> {
    let mut best: Option<NoMotion> = None;
    let mut i = 0;
    while i <= end {
        let Some(axis) = calibration_axis(a.fr(i).calibration_direction.as_deref()) else {
            i += 1;
            continue;
        };

        let start = i;
        while i < end
            && equals_ignore_case(
                a.fr(i + 1).calibration_direction.as_deref(),
                a.fr(start).calibration_direction.as_deref(),
            )
        {
            i += 1;
        }

        let last = i;
        i += 1;

        // the motion of the steps from the first step to the frame after the last one (or the
        // group's last frame)
        let stop = if last + 1 < a.count() && a.fr(last + 1).star.is_some_and(|p| p.is_valid) {
            last + 1
        } else {
            last
        };
        let mut steps = 0;
        let mut expected_sum = 0.0;
        let mut known = true;
        let mut first_step = -1;
        for j in start..stop {
            let (ms, d, _) = pulse(a.fr(j), axis);
            if ms <= 0 {
                continue;
            }

            if first_step < 0 {
                first_step = j;
            }

            steps += 1;
            if let Some(e) = expected_change(ms, d, a.rate(axis, a.fr(j))) {
                expected_sum += e.abs();
            } else {
                known = false;
            }
        }

        if steps < NO_MOTION_PULSES || !known || expected_sum < NO_MOTION_MIN_EXPECTED_PX {
            continue;
        }
        let Some(p0) = a.fr(first_step).star.filter(|p| p.is_valid) else {
            continue;
        };
        let Some(p1) = a.fr(stop).star.filter(|p| p.is_valid) else {
            continue;
        };

        let moved = p0.distance_to(p1);
        if moved < NO_MOTION_FRACTION * expected_sum
            && best.as_ref().is_none_or(|b| steps > b.pulses)
        {
            best = Some(NoMotion {
                axis,
                pulses: steps,
                expected_px: expected_sum,
                moved_px: moved,
                frame: a.fr(first_step).frame,
            });
        }
    }

    best
}

/// C# `string.Equals(a, b, StringComparison.OrdinalIgnoreCase)`.
fn equals_ignore_case(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.to_uppercase() == y.to_uppercase(),
        _ => false,
    }
}

fn calibration_axis(direction: Option<&str>) -> Option<GuideAxis> {
    match direction?.to_lowercase().as_str() {
        "west" | "east" => Some(GuideAxis::Ra),
        "north" | "south" => Some(GuideAxis::Dec),
        _ => None,
    }
}

/// The best field jump: size (px), stars, frame and seconds lost.
struct Jump {
    px: f64,
    stars: i32,
    frame: i64,
    lost_seconds: f64,
}

// FieldJump: the primary and ≥ 2 secondaries moved by the same vector (within 1.5 px) of ≥ 3 px
// (or ≥ ⅓ search region) between two consecutive frames, beyond what the pulse sent in between
// explains. The star may be lost in between (then the secondaries are judged on the loss
// frames); when the secondaries were not measured on the jump frame, they are judged where they
// are measured again (see SecondariesAfterJump).
fn field_jump(a: &Analysis<'_>) -> Option<IncidentDiagnosis> {
    let n = a.count();
    let min_jump = JUMP_MIN_PX.min(JUMP_REGION_FRACTION * a.search_region_px);
    let mut best: Option<Jump> = None;
    for i in 0..=a.trigger_index.min(n - 2) {
        let f = a.fr(i);
        if deliberate(f) || !measured(f) {
            continue;
        }
        let Some(p0) = primary_position(f) else {
            continue;
        };

        // the next frame with the star, across a loss
        let mut j = i + 1;
        while j < n
            && !a.fr(j).star_found
            && !deliberate(a.fr(j))
            && j - i <= JUMP_MAX_LOST_FRAMES
            && secs(a.fr(j).time, f.time) <= JUMP_MAX_LOST_SECONDS
        {
            j += 1;
        }

        if j >= n
            || deliberate(a.fr(j))
            || !a.fr(j).star_found
            || secs(a.fr(j).time, f.time) > JUMP_MAX_LOST_SECONDS
        {
            continue;
        }
        let Some(p1) = primary_position(a.fr(j)) else {
            continue;
        };
        let Some(expected) = a.expected_camera_motion(f) else {
            continue;
        };

        let rx = p1.x - p0.x;
        let ry = p1.y - p0.y;
        let jump =
            ((rx - expected.x) * (rx - expected.x) + (ry - expected.y) * (ry - expected.y)).sqrt();
        if (rx * rx + ry * ry).sqrt() < min_jump || jump < min_jump {
            continue;
        }

        let lost = j - i - 1;
        let before = measured_secondaries(f);
        let after = measured_secondaries(a.fr(j));
        let together = if lost == 0 {
            if len_i32(after.len()) >= JUMP_MIN_SECONDARIES {
                moved_by(&before, &after, rx, ry)
            } else {
                secondaries_after_jump(a, i, j, rx, ry, expected)
            }
        } else if !primary_unchanged(a, f, a.fr(j)) {
            // the star found again is not the one lost (or not as it was)
            continue;
        } else {
            // on the loss frames the secondaries may have been measured at their new places
            // already (the primary-dropout search); where the star is back, only after a short
            // loss
            let mut t = (i + 1..i + 1 + lost)
                .map(|k| moved_by(&before, &measured_secondaries(a.fr(k)), rx, ry))
                .max()
                .unwrap_or(0);
            if lost <= JUMP_SHORT_LOSS_FRAMES && len_i32(after.len()) >= JUMP_MIN_SECONDARIES {
                t = t.max(moved_by(&before, &after, rx, ry));
            }

            // a jump beyond the search boxes loses the secondaries too: judge them where they
            // are measured again, when the loss was sudden, the field did not stay where it was,
            // and no drift explains the move
            if t < JUMP_MIN_SECONDARIES && sudden_jump_loss(a, i, j, &before, expected, jump) {
                t = secondaries_after_jump(a, i, j, rx, ry, expected);
            }
            t
        };

        if together >= JUMP_MIN_SECONDARIES && best.as_ref().is_none_or(|b| jump > b.px) {
            best = Some(Jump {
                px: jump,
                stars: together + 1,
                frame: a.fr(if lost > 0 { i + 1 } else { j }).frame,
                lost_seconds: if lost > 0 {
                    secs(a.fr(j).time, a.fr(i + 1).time)
                } else {
                    0.0
                },
            });
        }
    }

    best.map(|jump| diagnose_field_jump(a, &jump))
}

fn diagnose_field_jump(a: &Analysis<'_>, b: &Jump) -> IncidentDiagnosis {
    let arcsec = a.pixel_scale.map(|s| b.px * s);
    let size = match arcsec {
        Some(s) => format!("{} px ({}″)", f1(b.px), f1(s)),
        None => format!("{} px", f1(b.px)),
    };
    let text = format!("{} stars jumped {size} at once", b.stars);
    let lost_text = if b.lost_seconds > 0.0 {
        format!("; the guide star was lost for {} s", f1(b.lost_seconds))
    } else {
        String::new()
    };
    let evidence = ev(
        "fieldJump",
        sentence(&(text.clone() + &lost_text)),
        Some(b.frame),
        &[
            ("jumpPx", r1(b.px).into()),
            ("jumpArcsec", r1_opt(arcsec).into()),
            ("stars", b.stars.into()),
        ],
    );
    result(
        IncidentCause::FieldJump,
        format!("Likely a field jump (bump, wind or cable snag): {text}{lost_text}."),
        vec![evidence],
    )
}

/// The star was lost between frames `i` and `j` the way a jump loses it: suddenly (not fading
/// before), with no loss frame showing the secondaries still where the pulse alone put them, and
/// farther (`jump_px`) than the drift the corrections before the loss fought would move it in
/// that time (clouds with a drift).
fn sudden_jump_loss(
    a: &Analysis<'_>,
    i: i32,
    j: i32,
    before: &[StarInfo],
    expected: GuidePoint,
    jump_px: f64,
) -> bool {
    let reference: Vec<i32> = (0..i)
        .rev()
        .filter(|&k| measured(a.fr(k)) && !deliberate(a.fr(k)))
        .take(REFERENCE_FRAMES)
        .collect();
    if let Some(normal) = median_or_null(reference.iter().map(|&k| a.primary_signal(a.fr(k))))
        && let Some(last) = a.primary_signal(a.fr(i))
        && last < UNDIMMED_FRACTION * normal
    {
        return false;
    }

    if (i + 1..j).any(|k| {
        moved_by(
            before,
            &measured_secondaries(a.fr(k)),
            expected.x,
            expected.y,
        ) >= JUMP_MIN_SECONDARIES
    }) {
        return false;
    }

    // the drift: what the pulses of the guide frames before the loss corrected, per second
    let mut mx = 0.0;
    let mut my = 0.0;
    for &k in &reference {
        let Some(e) = a.expected_camera_motion(a.fr(k)) else {
            return false;
        };

        mx += e.x;
        my += e.y;
    }

    let span = match (reference.first(), reference.last()) {
        (Some(&first), Some(&last)) if reference.len() > 1 => {
            secs(a.fr(first).time, a.fr(last).time)
        }
        _ => 0.0,
    };
    let drift = if span > 0.0 {
        (mx * mx + my * my).sqrt() / span * secs(a.fr(j).time, a.fr(i).time)
    } else {
        0.0
    };
    jump_px >= JUMP_DRIFT_FACTOR * drift
}

/// How many of the `before` stars are among `after` moved by (`rx`, `ry`).
fn moved_by(before: &[StarInfo], after: &[StarInfo], rx: f64, ry: f64) -> i32 {
    if after.is_empty() {
        return 0;
    }

    len_i32(
        before
            .iter()
            .filter(|s| {
                after
                    .iter()
                    .any(|t| distance(t, s.x + rx, s.y + ry) <= JUMP_TOLERANCE_PX)
            })
            .count(),
    )
}

/// The primary's SNR and mass in `now` are within ±50 % of `then` (unknown values pass).
fn primary_unchanged(
    a: &Analysis<'_>,
    then: &IncidentFrameRecord,
    now: &IncidentFrameRecord,
) -> bool {
    comparable(a.primary_signal(now), a.primary_signal(then))
        && comparable(finite(now.star_mass), finite(then.star_mass))
}

fn comparable(now: Option<f64>, then: Option<f64>) -> bool {
    match (now, then) {
        (Some(n), Some(t)) => {
            t <= 0.0 || t.is_nan() || ((n / t) - 1.0).abs() < PRIMARY_CHANGE_FRACTION
        }
        _ => true,
    }
}

/// The secondaries of frame `i` that followed the primary's jump to frame `j` although they were
/// not measured there; 0 when this cannot be judged.
///
/// PHD2 lists them unmeasured at their old places on a frame whose primary moved far, and not at
/// all on the next one. Where they are measured again, a field that jumped is at its place before
/// the jump plus the jump (`rx`, `ry`) plus the motion of the pulses sent since, i.e. pulled back
/// by the corrections; a primary that jumped alone (hot pixel, neighbour star) leaves them where
/// the pulses alone put them (`expected` = the motion of the pulse sent before the jump).
/// Requires the primary's SNR and mass to be unchanged by the jump (else it is the guide star's
/// own trouble).
fn secondaries_after_jump(
    a: &Analysis<'_>,
    i: i32,
    j: i32,
    rx: f64,
    ry: f64,
    expected: GuidePoint,
) -> i32 {
    let before = a.fr(i);
    let jumped = a.fr(j);
    if !measured(jumped) || !primary_unchanged(a, before, jumped) {
        return 0;
    }

    let secondaries = measured_secondaries(before);
    let mut px = 0.0_f64;
    let mut py = 0.0_f64;
    let mut k = j;
    while k < a.count() && k - j <= JUMP_RECHECK_FRAMES {
        let f = a.fr(k);
        if deliberate(f) {
            return 0;
        }

        let measured_list = measured_secondaries(f);
        if k > j && len_i32(measured_list.len()) >= JUMP_MIN_SECONDARIES {
            let tolerance = JUMP_TOLERANCE_PX + (JUMP_RATE_TOLERANCE * (px * px + py * py).sqrt());
            return len_i32(
                secondaries
                    .iter()
                    .filter(|s| {
                        measured_list.iter().any(|t| {
                            let with_jump = distance(t, s.x + rx + px, s.y + ry + py);
                            with_jump <= tolerance
                                && with_jump
                                    < distance(t, s.x + expected.x + px, s.y + expected.y + py)
                        })
                    })
                    .count(),
            );
        }

        // the pulses sent after this frame (none while the star is lost)
        let Some(motion) = a.expected_camera_motion(f) else {
            return 0;
        };

        px += motion.x;
        py += motion.y;
        k += 1;
    }

    0
}

fn distance(s: &StarInfo, x: f64, y: f64) -> f64 {
    ((s.x - x) * (s.x - x) + (s.y - y) * (s.y - y)).sqrt()
}

/// A secondary measured in its frame ("`FallbackRejected`" was measured too, only left out of the
/// primary-dropout estimate).
fn measured_secondary(s: &StarInfo) -> bool {
    !s.is_primary
        && !matches!(s.reject_reason.as_deref(), Some("DroppedZero" | "Lost"))
        && !TrackedStarStatus::is_unmeasured_reason(s.reject_reason.as_deref())
}

/// `Analysis.StarsOf(f).Where(MeasuredSecondary).ToList()`.
fn measured_secondaries(f: &IncidentFrameRecord) -> Vec<StarInfo> {
    stars_of(f)
        .iter()
        .filter(|s| measured_secondary(s))
        .cloned()
        .collect()
}

// Clouds: all tracked stars' SNR (mass) fell together by ≥ 50 % within ≤ 60 s near the trigger
// and recovered afterwards, or the stars were lost.
fn clouds(a: &Analysis<'_>) -> Option<IncidentDiagnosis> {
    let b = a.brightness()?;
    let n = a.count();
    let s = |i: i32| b.smooth[i as usize];

    // the deepest point near the trigger and the brightness before it
    let mut t = -1;
    for i in 0..n {
        if let Some(v) = s(i)
            && secs(a.fr(i).time, a.trigger_time).abs() <= CAUSE_WINDOW_SECONDS
            && (t < 0 || s(t).is_some_and(|st| v < st))
        {
            t = i;
        }
    }

    if t < 0 {
        return None;
    }

    let trough = s(t).unwrap_or(f64::NAN);
    let (lookback, peak) = brightness_before_trough(a, b, t);
    if peak.is_nan() || trough > (1.0 - FADE_FRACTION) * peak {
        return None;
    }

    // fade start (last undimmed frame), half-way point and end (near the trough)
    let u = last_index(lookback, t - 1, |i| {
        s(i).is_some_and(|v| v >= UNDIMMED_FRACTION * peak)
    });
    let h = first_index(u + 1, t, |i| {
        s(i).is_some_and(|v| v <= (1.0 - FADE_FRACTION) * peak)
    });
    let end = first_index(u + 1, t, |i| {
        s(i).is_some_and(|v| v <= trough + (TROUGH_FRACTION * (peak - trough)))
    });
    if u < 0 || h < 0 || secs(a.fr(h).time, a.fr(u).time) > CLOUDS_MAX_FADE_SECONDS {
        return None;
    }

    // every star faded, not only the field median: each against its brightness before the fade
    let (stars, min_drop) = b.faded(lookback, u, u + 1, t);
    if stars == 0 || stars < 2.min(b.reference_stars()) || min_drop < FADE_FRACTION {
        return None;
    }

    let total_loss =
        min_drop >= TOTAL_LOSS_FRACTION || (!a.fr(t).star_found && !is_saturated(a.fr(t)));
    let su = s(u).unwrap_or(f64::NAN);
    let recovered = first_index(t + 1, n - 1, |i| {
        s(i).is_some_and(|v| v >= RECOVERED_FRACTION * su)
    });
    if recovered < 0 && !total_loss {
        return None;
    }

    let seconds = secs(a.fr(h.max(end)).time, a.fr(u).time);
    let drop = pct(min_drop);
    let who = if stars == 1 {
        "the guide star".to_owned()
    } else {
        format!("all {stars} stars")
    };
    let faded = format!("{who} faded by {drop} % within {} s", f1(seconds));
    let mut evidence = vec![ev(
        "starsFaded",
        sentence(&faded),
        Some(a.fr(t).frame),
        &[
            ("stars", stars.into()),
            ("dropPercent", drop.into()),
            ("seconds", r1(seconds).into()),
        ],
    )];
    let outcome = if recovered >= 0 {
        let after = secs(a.fr(recovered).time, a.fr(h).time);
        evidence.push(ev(
            "recoveredAfter",
            format!(
                "{} came back after {} s.",
                if stars == 1 {
                    "The guide star"
                } else {
                    "The stars"
                },
                f1(after)
            ),
            Some(a.fr(recovered).frame),
            &[("seconds", r1(after).into())],
        ));
        format!("came back after {} s", f1(after))
    } else if stars == 1 {
        "was lost".to_owned()
    } else {
        "were lost".to_owned()
    };

    Some(result(
        IncidentCause::Clouds,
        format!("Likely clouds: {faded} and {outcome}."),
        evidence,
    ))
}

fn brightness_before_trough(a: &Analysis<'_>, b: &FieldBrightness, trough: i32) -> (i32, f64) {
    let mut lookback = trough;
    let mut peak = f64::NAN;
    for i in (0..trough)
        .rev()
        .take_while(|&i| secs(a.fr(trough).time, a.fr(i).time) <= LOOKBACK_SECONDS)
    {
        lookback = i;
        if let Some(v) = b.smooth[i as usize]
            && (v > peak || peak.is_nan() || v.is_nan())
        {
            peak = v;
        }
    }
    (lookback, peak)
}

// Dew: all stars fading over minutes while the HFD grows by ≥ 30 %.
fn dew(a: &Analysis<'_>) -> Option<IncidentDiagnosis> {
    let b = a.brightness()?;
    let usable: Vec<i32> = (0..=a.window_end)
        .filter(|&i| b.field[i as usize].is_some() && measured(a.fr(i)))
        .collect();
    if usable.len() < 2 * DEW_WINDOW_FRAMES {
        return None;
    }

    let start: Vec<i32> = usable[..DEW_WINDOW_FRAMES].to_vec();
    let late: Vec<i32> = usable[usable.len() - DEW_WINDOW_FRAMES..].to_vec();
    let seconds = secs(
        a.fr(late[DEW_WINDOW_FRAMES / 2]).time,
        a.fr(start[DEW_WINDOW_FRAMES / 2]).time,
    );
    if seconds < DEW_MIN_SECONDS {
        return None;
    }

    let (stars, min_drop) = b.faded_between(&start, &late);
    if stars == 0 || stars < 2.min(b.reference_stars()) || min_drop < DEW_MIN_FADE {
        return None;
    }

    let hfd_start = median_or_null(start.iter().map(|&i| a.frame_hfd(a.fr(i))));
    let hfd_late = median_or_null(late.iter().map(|&i| a.frame_hfd(a.fr(i))));
    let (Some(h0), Some(h1)) = (hfd_start, hfd_late) else {
        return None;
    };
    if h0 <= 0.0 || h1 / h0 - 1.0 < DEW_HFD_GROWTH {
        return None;
    }

    let drop = pct(min_drop);
    let growth = pct(h1 / h0 - 1.0);
    let minutes = seconds / 60.0;
    let who = if stars == 1 {
        "the guide star".to_owned()
    } else {
        format!("all {stars} stars")
    };
    let frame = late.last().map(|&i| a.fr(i).frame);
    let evidence = vec![
        ev(
            "starsFadingSlowly",
            sentence(&format!("{who} faded by {drop} % over {} min", f1(minutes))),
            frame,
            &[
                ("stars", stars.into()),
                ("dropPercent", drop.into()),
                ("minutes", r1(minutes).into()),
            ],
        ),
        ev(
            "hfdGrew",
            format!("The star size (HFD) grew by {growth} %."),
            frame,
            &[("percent", growth.into())],
        ),
    ];
    Some(result(
        IncidentCause::Dew,
        format!(
            "Likely dew: {who} faded by {drop} % over {} min while the HFD grew by {growth} %.",
            f1(minutes)
        ),
        evidence,
    ))
}

// GuideStarOnly: the primary was lost or its SNR/mass jumped while the secondaries stayed normal.
#[allow(clippy::too_many_lines, reason = "1:1 port of the C# rule")]
fn guide_star_only(a: &Analysis<'_>) -> Option<IncidentDiagnosis> {
    let b = a.brightness();
    for i in 0.max(a.trigger_index - GUIDE_STAR_LOOKBACK_FRAMES)..=a.window_end {
        let f = a.fr(i);
        if f.coach_measurement {
            continue;
        }

        let before: Vec<i32> = (0..i)
            .rev()
            .filter(|&j| measured(a.fr(j)) && !a.fr(j).coach_measurement)
            .take(REFERENCE_FRAMES)
            .collect();
        if before.is_empty() {
            continue;
        }

        let lost = !measured(f);
        let saturated = is_saturated(f);
        let ref_signal = median_or_null(before.iter().map(|&j| a.primary_signal(a.fr(j))));
        let ref_mass = median_or_null(before.iter().map(|&j| finite(a.fr(j).star_mass)));
        let change = match (lost, a.primary_signal(f), ref_signal) {
            (false, Some(signal), Some(r)) if r > 0.0 => Some((signal / r) - 1.0),
            _ => None,
        };
        let mass_change = match (finite(f.star_mass), ref_mass) {
            (Some(mass), Some(r)) if (!lost || is_mass_change(f)) && r > 0.0 => {
                Some((mass / r) - 1.0)
            }
            _ => None,
        };
        let jumped = change.unwrap_or(0.0).abs() >= PRIMARY_CHANGE_FRACTION
            || mass_change.unwrap_or(0.0).abs() >= PRIMARY_CHANGE_FRACTION;
        if !lost && !jumped {
            continue;
        }

        // the secondaries in this frame against their brightness before
        let (compared, normal) = b.map_or((0, 0), |b| {
            b.secondaries_normal(i, &before, SECONDARY_NORMAL_FRACTION)
        });
        let primary_only = if compared > 0 {
            f64::from(normal) >= (SECONDARY_NORMAL_SHARE * f64::from(compared)).ceil()
        } else {
            // no secondary measured: only what is certainly the primary's own trouble
            saturated || mass_change.is_some_and(|m| m >= PRIMARY_CHANGE_FRACTION)
        };
        if !primary_only {
            continue;
        }

        let drop: Option<i32> = if lost {
            if saturated { None } else { Some(100) }
        } else {
            change.map(|c| pct(-c))
        };
        let what = if lost {
            "the guide star was lost".to_owned()
        } else if change.unwrap_or(0.0).abs() >= PRIMARY_CHANGE_FRACTION {
            let c = change.unwrap_or(0.0);
            if c < 0.0 {
                format!("the guide star faded by {} %", pct(-c))
            } else {
                format!("the guide star brightened by {} %", pct(c))
            }
        } else {
            format!(
                "the guide star's mass changed by {} %",
                signed(pct(mass_change.unwrap_or(0.0)))
            )
        };
        let others = match normal {
            0 => String::new(),
            1 => " while 1 other star stayed normal".to_owned(),
            _ => format!(" while {normal} other stars stayed normal"),
        };
        let mut details: Vec<String> = Vec::new();
        let mut evidence = vec![ev(
            "primaryOnly",
            sentence(&(what.clone() + &others)),
            Some(f.frame),
            &[("dropPercent", drop.into()), ("secondaries", normal.into())],
        )];
        if saturated {
            evidence.push(ev(
                "saturated",
                "The guide star was saturated.".to_owned(),
                Some(f.frame),
                &[],
            ));
            details.push("saturated".to_owned());
        }

        if let Some(mc) = mass_change
            && (mc.abs() >= PRIMARY_CHANGE_FRACTION || is_mass_change(f))
        {
            evidence.push(ev(
                "massJump",
                format!("The guide star's mass changed by {} %.", signed(pct(mc))),
                Some(f.frame),
                &[("percent", pct(mc).into())],
            ));
            if lost || change.unwrap_or(0.0).abs() >= PRIMARY_CHANGE_FRACTION {
                details.push(format!("mass {} %", signed(pct(mc))));
            }
        } else if is_mass_change(f) {
            evidence.push(ev(
                "massJump",
                "The guide star's mass changed abruptly.".to_owned(),
                Some(f.frame),
                &[("percent", ParamValue::Null)],
            ));
            details.push("mass changed".to_owned());
        }

        let detail = if details.is_empty() {
            String::new()
        } else {
            format!(" ({})", details.join(", "))
        };
        return Some(result(
            IncidentCause::GuideStarOnly,
            format!("Likely a problem with the guide star only: {what}{detail}{others}."),
            evidence,
        ));
    }

    None
}

/// The best drift run.
struct Drift {
    axis: GuideAxis,
    frames: i32,
    limited: i32,
    error_px: f64,
    frame: i64,
    first_limited: i64,
}

// DriftTooFast: the star drifted steadily to ≥ 70 % of the search region over ≥ 5 frames while
// the pulses were limited or at the max duration.
fn drift_too_fast(a: &Analysis<'_>) -> Option<IncidentDiagnosis> {
    let edge = DRIFT_REGION_FRACTION * a.search_region_px;
    let mut best: Option<Drift> = None;
    for axis in AXES {
        let max_ms = a.max_duration_ms(axis);
        let mut start = -1;
        for i in 0..=a.window_end {
            let Some(e) = a.guide_error(a.fr(i), axis) else {
                start = -1;
                continue;
            };

            if start >= 0 {
                let p = a.fr(i - 1);
                let ep = a.ge(p, axis);
                let steady = e != 0.0
                    && sign(e) == sign(ep)
                    && e.abs() >= ep.abs() - DRIFT_NOISE_PX
                    && same_lock(p, a.fr(i))
                    && at_limit(p, axis, max_ms);
                if !steady {
                    start = i;
                }
            } else {
                start = i;
            }

            let frames = i - start + 1;
            let first = a.ge(a.fr(start), axis).abs();
            if frames < DRIFT_MIN_FRAMES
                || e.abs() < edge
                || e.abs() <= first + DRIFT_NOISE_PX
                || best.as_ref().is_some_and(|bb| e.abs() <= bb.error_px)
            {
                continue;
            }

            let limited_frames: Vec<i32> = (start..start + frames)
                .filter(|&j| at_limit(a.fr(j), axis, max_ms))
                .collect();
            best = Some(Drift {
                axis,
                frames,
                limited: len_i32(limited_frames.len()),
                error_px: e.abs(),
                frame: a.fr(i).frame,
                first_limited: limited_frames
                    .first()
                    .map_or(a.fr(i).frame, |&j| a.fr(j).frame),
            });
        }
    }

    let d = best?;
    let percent = pct(d.error_px / a.search_region_px);
    let label = axis_label(d.axis);
    let drift = format!(
        "the star drifted steadily to {percent} % of the search region in {label} over {} frames",
        d.frames
    );
    let limited = format!("{} {label} pulses were at the limit", d.limited);
    let evidence = vec![
        ev(
            "driftToEdge",
            sentence(&drift),
            Some(d.frame),
            &[
                ("percentOfRegion", percent.into()),
                ("frames", d.frames.into()),
                ("axis", axis_name(d.axis).into()),
            ],
        ),
        ev(
            "pulsesLimited",
            sentence(&limited),
            Some(d.first_limited),
            &[
                ("frames", d.limited.into()),
                ("axis", axis_name(d.axis).into()),
            ],
        ),
    ];
    Some(result(
        IncidentCause::DriftTooFast,
        format!("Likely a drift too fast for the corrections: {drift} while {limited}."),
        evidence,
    ))
}

fn at_limit(f: &IncidentFrameRecord, axis: GuideAxis, max_ms: i32) -> bool {
    let (ms, _, limited) = pulse(f, axis);
    limited || (max_ms > 0 && ms >= max_ms)
}

// PeriodicSpike: a spike incident, the worm period is known and ≥ 2 earlier spikes of the
// session lie within ±5 % of whole multiples (1-3) of it before this one.
fn periodic_spike(a: &Analysis<'_>) -> Option<IncidentDiagnosis> {
    if a.incident.kind != IncidentKind::Spike {
        return None;
    }
    let period = a.context.worm_period_seconds?;
    if period <= 0.0 || !period.is_finite() {
        return None;
    }

    let spike_time = a.spike_trigger.map_or(a.trigger_time, |t| t.time);
    let mut count = 0;
    for &earlier in &a.context.earlier_spikes {
        let dt = secs(spike_time, earlier);
        let k = (dt / period).round_ties_even() as i32;
        if dt > 0.0
            && (1..=MAX_PERIOD_MULTIPLE).contains(&k)
            && (dt - (f64::from(k) * period)).abs() <= PERIOD_TOLERANCE * f64::from(k) * period
        {
            count += 1;
        }
    }

    if count < MIN_EARLIER_SPIKES {
        return None;
    }

    let text = format!(
        "{count} earlier spikes came whole worm periods ({} s) before this one",
        f1(period)
    );
    let evidence = vec![
        ev(
            "spikeRepeats",
            sentence(&text),
            a.spike_trigger
                .and_then(|t| t.frame)
                .or_else(|| a.trigger_frame()),
            &[
                ("count", count.into()),
                ("periodSeconds", r1(period).into()),
            ],
        ),
        spike_evidence(a),
    ];
    Some(result(
        IncidentCause::PeriodicSpike,
        format!("Likely periodic error of the mount: {text}."),
        evidence,
    ))
}

// Unclear: what is known about the trigger.
fn unclear(a: &Analysis<'_>) -> IncidentDiagnosis {
    let mut evidence = Vec::new();
    let mut what: Option<String> = None;
    if a.incident.kind == IncidentKind::Spike || a.spike_trigger.is_some() {
        let spike = spike_evidence(a);
        what = Some(match spike.parameters.get("errorArcsec") {
            Some(ParamValue::Double(error)) => {
                format!("an error spike of {}″", f1(*error))
                    + &match spike.parameters.get("rmsArcsec") {
                        Some(ParamValue::Double(rms)) => format!(" at {}″ RMS", f1(*rms)),
                        _ => String::new(),
                    }
            }
            _ => "an error spike".to_owned(),
        });
        evidence.push(spike);
    }

    let lost_index = if a.trigger_index < 0 {
        -1
    } else {
        first_index(a.trigger_index, a.window_end, |i| !a.fr(i).star_found)
    };
    if lost_index >= 0 || a.incident.kind == IncidentKind::StarLost {
        let mut status: Option<String> = if lost_index >= 0 {
            a.fr(lost_index).lost_status.clone()
        } else {
            None
        };
        if status.is_none() {
            status = a
                .trigger
                .and_then(|t| t.detail.clone())
                .or_else(|| a.trigger.map(|t| t.message.clone()));
        }
        let text = match status.as_deref() {
            Some(s) if !s.trim().is_empty() => format!("the guide star was lost ({s})"),
            _ => "the guide star was lost".to_owned(),
        };
        evidence.push(ev(
            "starLost",
            sentence(&text),
            if lost_index >= 0 {
                Some(a.fr(lost_index).frame)
            } else {
                a.trigger_frame()
            },
            &[("status", status.into())],
        ));
        if what.is_none() {
            what = Some(text);
        }
    }

    let kind = a.trigger.map_or(a.incident.kind, |t| t.kind);
    evidence.push(ev(
        "trigger",
        format!("The incident was triggered by {kind:?}."),
        a.trigger_frame(),
        &[("kind", format!("{kind:?}").into())],
    ));
    let what = what.unwrap_or_else(|| format!("no rule matched the {kind:?} incident"));
    result(
        IncidentCause::Unclear,
        format!("Likely cause unclear: {what}."),
        evidence,
    )
}

/// The spike's total error and the RMS of the guide frames before it (arcsec, null without a
/// pixel scale).
fn spike_evidence(a: &Analysis<'_>) -> IncidentEvidence {
    let index = a.spike_trigger.map_or(a.trigger_index, |st| a.index_of(st));
    let mut error: Option<f64> = None;
    let mut rms: Option<f64> = None;
    if index >= 0 {
        let f = a.fr(index);
        if let Some(ra) = a.guide_error(f, GuideAxis::Ra) {
            let dec = a.guide_error(f, GuideAxis::Dec).unwrap_or(0.0);
            error = Some((ra * ra + dec * dec).sqrt());
        }

        let mut ras = Vec::new();
        let mut decs = Vec::new();
        let mut j = index - 1;
        while j >= 0 && ras.len() < SPIKE_RMS_FRAMES {
            if let Some(r) = a.guide_error(a.fr(j), GuideAxis::Ra) {
                ras.push(r);
                decs.push(a.guide_error(a.fr(j), GuideAxis::Dec).unwrap_or(0.0));
            }
            j -= 1;
        }

        if ras.len() >= 2 {
            rms = Some((variance(&ras) + variance(&decs)).sqrt());
        }
    }

    let error_arcsec = error.zip(a.pixel_scale).map(|(e, s)| e * s);
    let rms_arcsec = rms.zip(a.pixel_scale).map(|(r, s)| r * s);
    let text = match error_arcsec {
        Some(e) => {
            format!("The error spiked to {}″", format_custom(e, "0.##"))
                + &match rms_arcsec {
                    Some(r2) => format!(" (RMS before: {}″).", format_custom(r2, "0.##")),
                    None => ".".to_owned(),
                }
        }
        None => "The error spiked.".to_owned(),
    };
    ev(
        "spike",
        text,
        if index >= 0 {
            Some(a.fr(index).frame)
        } else {
            a.trigger_frame()
        },
        &[
            ("errorArcsec", r2_opt(error_arcsec).into()),
            ("rmsArcsec", r2_opt(rms_arcsec).into()),
        ],
    )
}

// ---- helpers ----

fn ev(
    code: &str,
    message: String,
    frame: Option<i64>,
    parameters: &[(&str, ParamValue)],
) -> IncidentEvidence {
    let mut p = ParamMap::new();
    for (key, value) in parameters {
        p.insert((*key).to_owned(), value.clone());
    }

    IncidentEvidence {
        code: code.to_owned(),
        message,
        parameters: p,
        frame,
    }
}

fn result(
    cause: IncidentCause,
    message: String,
    evidence: Vec<IncidentEvidence>,
) -> IncidentDiagnosis {
    let parameters = evidence.first().map_or_default(|e| e.parameters.clone());
    IncidentDiagnosis {
        cause,
        message,
        parameters,
        evidence,
    }
}

/// Frames in which the star is moved on purpose (or whose measurement is not a guide step).
fn deliberate(f: &IncidentFrameRecord) -> bool {
    f.settling || f.dithering || f.coach_measurement || f.calibration_direction.is_some()
}

/// The primary star itself was measured (not lost, not estimated from the secondaries).
fn measured(f: &IncidentFrameRecord) -> bool {
    f.star_found && !f.primary_estimated
}

fn is_saturated(f: &IncidentFrameRecord) -> bool {
    f.lost_status
        .as_deref()
        .is_some_and(|s| s.to_lowercase().contains("saturat"))
}

fn is_mass_change(f: &IncidentFrameRecord) -> bool {
    f.lost_status
        .as_deref()
        .is_some_and(|s| s.to_lowercase().contains("mass change"))
}

/// A telemetry-only incident has no star list: the primary from the frame values.
fn stars_of(f: &IncidentFrameRecord) -> Cow<'_, [StarInfo]> {
    if !f.stars.is_empty() {
        return Cow::Borrowed(&f.stars);
    }

    match f.star {
        Some(p) if p.is_valid => Cow::Owned(vec![StarInfo {
            x: p.x,
            y: p.y,
            snr: f.snr.unwrap_or(0.0),
            mass: f.star_mass.unwrap_or(0.0),
            hfd: f.hfd.unwrap_or(0.0),
            is_primary: true,
            used: true,
            weight: 1.0,
            reject_reason: None,
        }]),
        _ => Cow::Owned(Vec::new()),
    }
}

fn primary_position(f: &IncidentFrameRecord) -> Option<GuidePoint> {
    if let Some(p) = f.star
        && p.is_valid
    {
        return Some(p);
    }

    stars_of(f)
        .iter()
        .find(|s| s.is_primary)
        .map(|p| GuidePoint::new(p.x, p.y))
}

fn same_lock(a: &IncidentFrameRecord, b: &IncidentFrameRecord) -> bool {
    let la = a.lock.filter(|p| p.is_valid);
    let lb = b.lock.filter(|p| p.is_valid);
    match (la, lb) {
        (Some(p), Some(q)) => p.distance_to(q) < LOCK_TOLERANCE_PX,
        (None, None) => true,
        _ => false,
    }
}

fn pulse(f: &IncidentFrameRecord, axis: GuideAxis) -> (i32, Option<GuideDirection>, bool) {
    if axis == GuideAxis::Ra {
        (f.ra_duration_ms, f.ra_direction, f.ra_limited)
    } else {
        (f.dec_duration_ms, f.dec_direction, f.dec_limited)
    }
}

/// Signed change of the mount-axis error a pulse should cause, px: West and South reduce a
/// positive error (see `MountTransform`).
fn expected_change(ms: i32, direction: Option<GuideDirection>, rate: Option<f64>) -> Option<f64> {
    match (direction, rate) {
        (Some(d), Some(r)) if ms > 0 => {
            let s = if matches!(d, GuideDirection::West | GuideDirection::South) {
                -1
            } else {
                1
            };
            Some(f64::from(s * ms) * r)
        }
        _ => None,
    }
}

/// The pulse direction that reduces an error of this sign.
fn against(error: f64, axis: GuideAxis) -> GuideDirection {
    if axis == GuideAxis::Ra {
        if error > 0.0 {
            GuideDirection::West
        } else {
            GuideDirection::East
        }
    } else if error > 0.0 {
        GuideDirection::South
    } else {
        GuideDirection::North
    }
}

fn axis_name(axis: GuideAxis) -> &'static str {
    if axis == GuideAxis::Ra { "ra" } else { "dec" }
}

fn axis_label(axis: GuideAxis) -> &'static str {
    if axis == GuideAxis::Ra { "RA" } else { "Dec" }
}

/// "Ra axis" / "Dec axis" (the guider's runaway detail) → axis.
fn axis_from_text(text: Option<&str>) -> Option<GuideAxis> {
    for word in text
        .unwrap_or_default()
        .split(WORD_SEPARATORS)
        .filter(|w| !w.is_empty())
    {
        if word.eq_ignore_ascii_case("ra") {
            return Some(GuideAxis::Ra);
        }

        if word.eq_ignore_ascii_case("dec") {
            return Some(GuideAxis::Dec);
        }
    }

    None
}

fn first_index(from: i32, to: i32, predicate: impl Fn(i32) -> bool) -> i32 {
    let mut i = from.max(0);
    while i <= to {
        if predicate(i) {
            return i;
        }
        i += 1;
    }

    -1
}

fn last_index(from: i32, to: i32, predicate: impl Fn(i32) -> bool) -> i32 {
    let mut i = to;
    while i >= from.max(0) {
        if predicate(i) {
            return i;
        }
        i -= 1;
    }

    -1
}

/// C# `Math.Sign(double)`.
fn sign(v: f64) -> i32 {
    if v > 0.0 {
        1
    } else if v < 0.0 {
        -1
    } else {
        0
    }
}

fn finite(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite())
}

/// Median; sorts `values` (C# `List.Sort`).
#[allow(
    clippy::manual_midpoint,
    reason = "preserve the pinned C# calculation order"
)]
fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[(n / 2) - 1] + values[n / 2]) / 2.0
    }
}

fn median_or_null(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    let mut list: Vec<f64> = values.flatten().filter(|x| x.is_finite()).collect();
    if list.is_empty() {
        None
    } else {
        Some(median(&mut list))
    }
}

fn variance(values: &[f64]) -> f64 {
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n
}

/// C# `Math.Round(value, digits)`.
fn round_digits(value: f64, digits: i32) -> f64 {
    let power10 = 10f64.powi(digits);
    if value.abs() < 1e16 {
        (value * power10).round_ties_even() / power10
    } else {
        value
    }
}

fn r1(v: f64) -> f64 {
    round_digits(v, 1)
}

fn r1_opt(v: Option<f64>) -> Option<f64> {
    v.map(|x| round_digits(x, 1))
}

fn r2_opt(v: Option<f64>) -> Option<f64> {
    v.map(|x| round_digits(x, 2))
}

/// `(int)Math.Round(fraction * 100)`.
fn pct(fraction: f64) -> i32 {
    (fraction * 100.0).round_ties_even() as i32
}

fn signed(v: i32) -> String {
    if v > 0 {
        format!("+{v}")
    } else {
        v.to_string()
    }
}

/// `v.ToString("0.#", InvariantCulture)`.
fn f1(v: f64) -> String {
    format_custom(v, "0.#")
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut s: String = first.to_uppercase().collect();
            s.push_str(chars.as_str());
            s.push('.');
            s
        }
    }
}

fn join_and(parts: &[String]) -> String {
    match parts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => parts.concat(),
    }
}

/// The incident's frames and context, with the derived values the rules share.
struct Analysis<'a> {
    incident: &'a Incident,
    /// Frames in time order.
    frames: Vec<&'a IncidentFrameRecord>,
    triggers: &'a [IncidentTrigger],
    markers: &'a [IncidentMarker],
    context: &'a IncidentContext,
    /// Guide camera scale, arcsec/px, `None` when unknown.
    pixel_scale: Option<f64>,
    search_region_px: f64,
    trigger: Option<&'a IncidentTrigger>,
    spike_trigger: Option<&'a IncidentTrigger>,
    /// Index of the first trigger's frame (the last frame without a trigger), -1 without frames.
    trigger_index: i32,
    trigger_time: Time,
    /// Last frame that can still show the first trigger's cause.
    window_end: i32,
    /// Camera ⇄ mount transform from the calibrated axis angles, `None` when not calibrated.
    transform: Option<MountTransform>,
    /// Brightness is the SNR; the mass when the telemetry has no SNR.
    use_snr: bool,
    brightness: OnceCell<Option<FieldBrightness>>,
}

impl<'a> Analysis<'a> {
    fn new(incident: &'a Incident) -> Self {
        let mut frames: Vec<&IncidentFrameRecord> = incident.frames.iter().collect();
        frames.sort_by_key(|f| f.time);
        let context = &incident.context;
        let tags = &incident.tags;
        let pixel_scale =
            (tags.pixel_scale > 0.0 && tags.pixel_scale.is_finite()).then_some(tags.pixel_scale);
        let search_region_px = f64::from(1.max(context.search_region_px));
        let triggers = incident.triggers.as_slice();
        let trigger = triggers.first();
        let spike_trigger = triggers.iter().find(|t| t.kind == IncidentKind::Spike);
        let transform = match (context.ra_angle_deg, context.dec_angle_deg) {
            (Some(ra), Some(dec)) if ra.is_finite() && dec.is_finite() => {
                Some(MountTransform::new(
                    MountTransform::radians(ra),
                    MountTransform::radians(dec),
                    context.ra_rate_px_per_ms.unwrap_or(0.0),
                    context.dec_rate_px_per_ms.unwrap_or(0.0),
                ))
            }
            _ => None,
        };
        let use_snr = frames
            .iter()
            .any(|f| f.snr.is_some_and(|s| s > 0.0) || f.stars.iter().any(|s| s.snr > 0.0));
        let mut a = Self {
            incident,
            frames,
            triggers,
            markers: incident.markers.as_slice(),
            context,
            pixel_scale,
            search_region_px,
            trigger,
            spike_trigger,
            trigger_index: -1,
            trigger_time: incident.start,
            window_end: -1,
            transform,
            use_snr,
            brightness: OnceCell::new(),
        };
        a.trigger_index = if a.frames.is_empty() {
            -1
        } else {
            match trigger {
                None => a.count() - 1,
                Some(t) => a.index_of(t),
            }
        };
        a.trigger_time = match trigger {
            Some(t) => t.time,
            None if a.trigger_index >= 0 => a.fr(a.trigger_index).time,
            None => incident.start,
        };
        a.window_end = if a.trigger_index < 0 {
            -1
        } else {
            (a.count() - 1).min(a.trigger_index + LOOKAHEAD_FRAMES)
        };
        a
    }

    fn count(&self) -> i32 {
        len_i32(self.frames.len())
    }

    /// `Frames[i]` (panics like the C# list on a bad index).
    fn fr(&self, i: i32) -> &'a IncidentFrameRecord {
        self.frames[i as usize]
    }

    fn trigger_frame(&self) -> Option<i64> {
        self.trigger
            .and_then(|t| t.frame)
            .or_else(|| (self.trigger_index >= 0).then(|| self.fr(self.trigger_index).frame))
    }

    fn brightness(&self) -> Option<&FieldBrightness> {
        self.brightness
            .get_or_init(|| FieldBrightness::build(self))
            .as_ref()
    }

    fn index_of(&self, t: &IncidentTrigger) -> i32 {
        if self.frames.is_empty() {
            return -1;
        }

        if let Some(n) = t.frame
            && let Some(by_number) = self.frames.iter().position(|f| f.frame == n)
        {
            return len_i32(by_number);
        }

        let mut last = 0;
        for (i, f) in self.frames.iter().enumerate() {
            if f.time <= t.time {
                last = len_i32(i);
            }
        }

        last
    }

    /// A trigger up to the last frame that can still show the first trigger's cause.
    fn in_window(&self, t: &IncidentTrigger) -> bool {
        self.trigger == Some(t) || (self.window_end >= 0 && t.time <= self.fr(self.window_end).time)
    }

    fn max_duration_ms(&self, axis: GuideAxis) -> i32 {
        if axis == GuideAxis::Ra {
            self.context.max_ra_duration_ms
        } else {
            self.context.max_dec_duration_ms
        }
    }

    /// Guide rate in px/ms: calibrated, else from the mount's guide rate and the pixel scale
    /// (first calibration).
    fn rate(&self, axis: GuideAxis, f: &IncidentFrameRecord) -> Option<f64> {
        let calibrated = if axis == GuideAxis::Ra {
            self.context.ra_rate_px_per_ms
        } else {
            self.context.dec_rate_px_per_ms
        };
        if let Some(c) = finite(calibrated)
            && c > 0.0
        {
            return Some(c);
        }

        let scale = self.pixel_scale?;
        let m = f.mount.as_ref()?;
        let g = finite(if axis == GuideAxis::Ra {
            m.guide_rate_ra
        } else {
            m.guide_rate_dec
        })?;
        if g <= 0.0 {
            return None;
        }

        let cos_dec = match finite(m.declination_deg) {
            Some(d) if axis == GuideAxis::Ra => MountTransform::radians(d).cos().abs(),
            _ => 1.0,
        };
        // 1× sidereal: the step motion of a mount that is not calibrated yet
        Some(g * sidereal::ARCSEC_PER_SECOND * cos_dec / scale / 1000.0)
    }

    /// Mount-axis error of a frame, px (the guider's raw distance, else the camera offset
    /// through the calibration).
    fn axis_error(&self, f: &IncidentFrameRecord, axis: GuideAxis) -> Option<f64> {
        if let Some(raw) = finite(if axis == GuideAxis::Ra {
            f.ra_distance_raw
        } else {
            f.dec_distance_raw
        }) {
            return Some(raw);
        }

        if let Some(t) = &self.transform
            && let Some(dx) = finite(f.dx)
            && let Some(dy) = finite(f.dy)
        {
            let m = t.camera_to_mount(GuidePoint::new(dx, dy));
            return Some(if axis == GuideAxis::Ra { m.x } else { m.y });
        }

        None
    }

    /// Mount-axis error of a guide frame; `None` for deliberate moves and frames without the
    /// star.
    fn guide_error(&self, f: &IncidentFrameRecord, axis: GuideAxis) -> Option<f64> {
        if deliberate(f) || !f.star_found {
            None
        } else {
            self.axis_error(f, axis)
        }
    }

    /// `GuideError(f, axis)!.Value` where the rules know it is there.
    fn ge(&self, f: &IncidentFrameRecord, axis: GuideAxis) -> f64 {
        self.guide_error(f, axis).unwrap_or(f64::NAN)
    }

    /// Star motion along a mount axis between two frames, px, with the sign of the axis error.
    fn axis_motion(
        &self,
        a: &IncidentFrameRecord,
        b: &IncidentFrameRecord,
        axis: GuideAxis,
    ) -> Option<f64> {
        if a.calibration_direction.is_none()
            && b.calibration_direction.is_none()
            && same_lock(a, b)
            && let Some(ea) = self.axis_error(a, axis)
            && let Some(eb) = self.axis_error(b, axis)
        {
            return Some(eb - ea);
        }

        if let Some(t) = &self.transform
            && let Some(pa) = a.star.filter(|p| p.is_valid)
            && let Some(pb) = b.star.filter(|p| p.is_valid)
        {
            let m = t.camera_to_mount(pb - pa);
            return Some(if axis == GuideAxis::Ra { m.x } else { m.y });
        }

        None
    }

    /// Camera motion the pulses sent after a frame should cause, px; (0, 0) without pulses,
    /// `None` when unknown.
    fn expected_camera_motion(&self, f: &IncidentFrameRecord) -> Option<GuidePoint> {
        let mut mx = 0.0;
        let mut my = 0.0;
        let mut any = false;
        for axis in AXES {
            let (ms, direction, _) = pulse(f, axis);
            if ms <= 0 {
                continue;
            }

            let e = expected_change(ms, direction, self.rate(axis, f))?;
            any = true;
            if axis == GuideAxis::Ra {
                mx = e;
            } else {
                my = e;
            }
        }

        if !any {
            return Some(GuidePoint::new(0.0, 0.0));
        }

        self.transform
            .as_ref()
            .map(|t| t.mount_to_camera(GuidePoint::new(mx, my)))
    }

    /// Brightness of a tracked star, `None` when it was not measured in this frame.
    fn signal(&self, f: &IncidentFrameRecord, s: &StarInfo) -> Option<f64> {
        if s.is_primary {
            return self.primary_signal_of(f, Some(s));
        }

        if s.reject_reason.as_deref() == Some("DroppedZero")
            || TrackedStarStatus::is_unmeasured_reason(s.reject_reason.as_deref())
        {
            return None;
        }

        finite(Some(if self.use_snr { s.snr } else { s.mass })).map(|v| v.max(0.0))
    }

    fn primary_signal(&self, f: &IncidentFrameRecord) -> Option<f64> {
        let stars = stars_of(f);
        self.primary_signal_of(f, stars.iter().find(|s| s.is_primary))
    }

    /// Brightness of the primary. Lost: what the tracker measured in its search box (the frame
    /// value), nothing when unknown. The star list keeps the last good values of a lost primary,
    /// so it is not used then. `None` for an estimated primary (stale values) and a saturated
    /// one (not faded).
    fn primary_signal_of(&self, f: &IncidentFrameRecord, s: Option<&StarInfo>) -> Option<f64> {
        let frame_value = finite(if self.use_snr { f.snr } else { f.star_mass });
        if measured(f) {
            let v = frame_value.or_else(|| {
                s.and_then(|s| finite(Some(if self.use_snr { s.snr } else { s.mass })))
            });
            return v.map(|x| x.max(0.0));
        }

        if f.primary_estimated || is_saturated(f) {
            return None;
        }

        Some(frame_value.unwrap_or(0.0).max(0.0))
    }

    /// Median HFD of the measured stars of a frame, px.
    fn frame_hfd(&self, f: &IncidentFrameRecord) -> Option<f64> {
        let mut hfds = Vec::new();
        for s in stars_of(f).iter() {
            let hfd = if s.is_primary {
                if measured(f) {
                    Some(finite(f.hfd).unwrap_or(s.hfd))
                } else {
                    None
                }
            } else if self.signal(f, s).is_some_and(|v| v > 0.0) {
                Some(s.hfd)
            } else {
                None
            };
            if let Some(h) = hfd
                && h > 0.0
                && h.is_finite()
            {
                hfds.push(h);
            }
        }

        if hfds.is_empty() {
            None
        } else {
            Some(median(&mut hfds))
        }
    }

    /// For each star of `a`, the same star in `b` (nearest after the primary's shift), `None`
    /// when not found.
    fn match_stars(
        &self,
        a: &IncidentFrameRecord,
        b: &IncidentFrameRecord,
    ) -> Vec<Option<StarInfo>> {
        let sa = stars_of(a);
        let sb = stars_of(b);
        let mut matched: Vec<Option<StarInfo>> = vec![None; sa.len()];
        let mut sx = 0.0;
        let mut sy = 0.0;
        if let Some(pa) = primary_position(a)
            && let Some(pb) = primary_position(b)
        {
            sx = pb.x - pa.x;
            sy = pb.y - pa.y;
        }

        for k in 0..sa.len() {
            if sa[k].is_primary {
                matched[k] = sb.iter().find(|s| s.is_primary).cloned();
                continue;
            }

            // guide stars are further apart than the search region (the star finder drops
            // crowded ones)
            let mut nearest = self.search_region_px;
            for s in sb.iter() {
                let d = ((s.x - sa[k].x - sx).powf(2.0) + (s.y - sa[k].y - sy).powf(2.0)).sqrt();
                if !s.is_primary && d <= nearest {
                    nearest = d;
                    matched[k] = Some(s.clone());
                }
            }
        }

        matched
    }
}

/// Brightness of each star of a reference frame (the fullest frame before the trigger) through
/// the incident, relative to the reference, and the field median of it.
struct FieldBrightness {
    /// The reference frame's stars with a brightness.
    stars: Vec<StarInfo>,
    /// `[frame][star]`: brightness relative to the reference frame, `None` when not measured.
    ratio: Vec<Vec<Option<f64>>>,
    /// Median of the stars' ratios per frame, `None` without a measured star (and for Coach
    /// frames: exposure and gain change).
    field: Vec<Option<f64>>,
    /// `field` smoothed over 3 frames (a single dark frame is not a fade).
    smooth: Vec<Option<f64>>,
}

impl FieldBrightness {
    fn reference_stars(&self) -> i32 {
        len_i32(self.stars.len())
    }

    fn build(a: &Analysis<'_>) -> Option<Self> {
        let n = a.count();
        let mut reference = -1;
        let mut best_count = 0;
        let mut best_primary = 0.0;
        let mut pass = 0;
        while pass < 2 && reference < 0 {
            // the fullest measurement before the trigger (else anywhere), brightest primary on a
            // tie
            let last = if pass == 0 { a.trigger_index } else { n - 1 };
            for i in 0..=last {
                let f = a.fr(i);
                if !measured(f) || f.coach_measurement || f.settling || f.dithering {
                    continue;
                }

                let count = stars_of(f)
                    .iter()
                    .filter(|s| a.signal(f, s).is_some_and(|v| v > 0.0))
                    .count();
                let primary = a.primary_signal(f).unwrap_or(0.0);
                if count > best_count
                    || (count == best_count && count > 0 && primary > best_primary)
                {
                    reference = i;
                    best_count = count;
                    best_primary = primary;
                }
            }
            pass += 1;
        }

        if reference < 0 {
            return None;
        }

        let ref_frame = a.fr(reference);
        let all = stars_of(ref_frame);
        let used: Vec<usize> = (0..all.len())
            .filter(|&k| a.signal(ref_frame, &all[k]).is_some_and(|v| v > 0.0))
            .collect();
        let stars: Vec<StarInfo> = used.iter().map(|&k| all[k].clone()).collect();
        let ref_signal: Vec<f64> = stars
            .iter()
            .map(|s| a.signal(ref_frame, s).unwrap_or(f64::NAN))
            .collect();
        let count = a.frames.len();
        let mut ratio = vec![vec![None; stars.len()]; count];
        let mut field = vec![None; count];
        for (i, f) in a.frames.iter().enumerate() {
            if f.coach_measurement {
                continue;
            }

            let matched = a.match_stars(ref_frame, f);
            let mut values = Vec::new();
            for k in 0..stars.len() {
                let m = matched[used[k]].as_ref();
                let signal = if stars[k].is_primary {
                    a.primary_signal_of(f, m)
                } else {
                    m.and_then(|m| a.signal(f, m))
                };
                if let Some(v) = signal {
                    ratio[i][k] = Some(v / ref_signal[k]);
                    values.push(v / ref_signal[k]);
                }
            }

            field[i] = if values.is_empty() {
                None
            } else {
                Some(median(&mut values))
            };
        }

        let mut smooth = vec![None; count];
        for i in 0..count {
            if field[i].is_some() {
                smooth[i] =
                    median_or_null((i.saturating_sub(1)..(i + 2).min(count)).map(|j| field[j]));
            }
        }

        Some(Self {
            stars,
            ratio,
            field,
            smooth,
        })
    }

    /// Per star: its median brightness in [`before_from`, `before_to`] against its faintest in
    /// [`from`, `to`]. Returns the number of stars compared and the smallest drop.
    fn faded(&self, before_from: i32, before_to: i32, from: i32, to: i32) -> (i32, f64) {
        let mut stars = 0;
        let mut min_drop: f64 = 1.0;
        for k in 0..self.stars.len() {
            let before = median_or_null(
                (before_from..before_from + 0.max(before_to - before_from + 1))
                    .map(|i| self.ratio[i as usize][k]),
            );
            let during: Vec<f64> = (from..from + 0.max(to - from + 1))
                .filter_map(|i| self.ratio[i as usize][k])
                .collect();
            let Some(b) = before else {
                continue;
            };
            if b <= 0.0 || during.is_empty() {
                continue;
            }

            stars += 1;
            let min_during = during.iter().copied().fold(f64::INFINITY, f64::min);
            min_drop = min_drop.min(0.0_f64.max(1.0 - (min_during / b)));
        }

        (stars, min_drop)
    }

    /// Per star: median brightness in the `early` frames against the `late` ones.
    fn faded_between(&self, early: &[i32], late: &[i32]) -> (i32, f64) {
        let mut stars = 0;
        let mut min_drop: f64 = 1.0;
        for k in 0..self.stars.len() {
            let before = median_or_null(early.iter().map(|&i| self.ratio[i as usize][k]));
            let after = median_or_null(late.iter().map(|&i| self.ratio[i as usize][k]));
            let (Some(b), Some(l)) = (before, after) else {
                continue;
            };
            if b <= 0.0 {
                continue;
            }

            stars += 1;
            min_drop = min_drop.min(0.0_f64.max(1.0 - (l / b)));
        }

        (stars, min_drop)
    }

    /// Secondaries measured in `frame` and how many of them are within ±`tolerance` of their
    /// brightness in `before`.
    fn secondaries_normal(&self, frame: i32, before: &[i32], tolerance: f64) -> (i32, i32) {
        let mut compared = 0;
        let mut normal = 0;
        for k in 0..self.stars.len() {
            if self.stars[k].is_primary {
                continue;
            }
            let Some(now) = self.ratio[frame as usize][k] else {
                continue;
            };
            let Some(b) = median_or_null(before.iter().map(|&i| self.ratio[i as usize][k])) else {
                continue;
            };
            if b <= 0.0 {
                continue;
            }

            compared += 1;
            let r = now / b;
            if r >= 1.0 - tolerance && r <= 1.0 / (1.0 - tolerance) {
                normal += 1;
            }
        }

        (compared, normal)
    }
}
