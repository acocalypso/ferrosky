// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The course of a night: single frames, autofocus runs and what the time went into.
//!
//! Steps overlap: a trigger centers while its own step runs, and a picture is read out while the
//! mount already moves. The course therefore keeps every interval with its [`NightUse`], and the
//! report gives each instant to the most important one. The parts add up to the whole night.

use crate::events::Event;
use crate::guider::GuiderEvent;
use crate::jobs::{JobEvent, JobSnapshot};
use ferrosky_core::bus::Stamped;
use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::meta::ImageType;
use ferrosky_equipment::EquipmentEvent;
use ferrosky_guiding::GuiderNotification;
use ferrosky_imaging::ImageRecord;
use ferrosky_proto::{
    NightDetails, NightDevice, NightFocus, NightFrame, NightQuality, NightRange, NightSpan,
    NightTarget, NightTime, NightUse, Timestamp,
};
use ferrosky_sequencer::runtime::NodeStatus;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// Most frames of a report.
const FRAMES_MAX: usize = 3_000;
/// Most intervals kept; a night of 5 s exposures stays below it.
const INTERVALS_MAX: usize = 20_000;
/// Most autofocus runs of a report.
const FOCUS_MAX: usize = 500;
/// A frame is blurred when its HFR is above this multiple of the median of its group.
const BLURRED_FACTOR: f64 = 1.3;
/// A frame has few stars below this share of the median of its group.
const FEW_STARS_SHARE: f64 = 0.5;
/// Frames of one target and filter needed before one of them can stand out.
const GROUP_MIN: usize = 4;
/// The first exposure begins before the event that opens the session; nothing begins earlier.
const LEAD: jiff::SignedDuration = jiff::SignedDuration::from_hours(2);
/// Exposures of one target closer than this are shown as one span, seconds.
const JOIN_S: f64 = 120.0;

/// Kind and name of a sequence step (`plateSolve.center "M 31"`), if the step is known.
pub type StepFn = Arc<dyn Fn(Uuid) -> Option<String> + Send + Sync>;
/// The active profile and the connected devices.
pub type RigFn = Arc<dyn Fn() -> (Option<String>, Vec<NightDevice>) + Send + Sync>;
/// Altitudes of J2000 coordinates and of the Moon at the given instants, `None` without a site.
/// It runs on a blocking thread.
pub type AltitudeFn =
    Arc<dyn Fn(f64, f64, &[jiff::Timestamp]) -> Option<Vec<(f64, Option<f64>)>> + Send + Sync>;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Interval {
    kind: NightUse,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
    target: Option<u32>,
}

/// Something that began and has not ended yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Running {
    Step(Uuid),
    Slew,
    Flip,
    Settle,
    Unsafe,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TargetNote {
    first: jiff::Timestamp,
    last: jiff::Timestamp,
    ra_deg: Option<f64>,
    dec_deg: Option<f64>,
    position_angle_deg: Option<f64>,
    /// Sharpest frame: its picture represents the target.
    best: Option<(Uuid, f64)>,
}

/// The course of the open session.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Course {
    profile: Option<String>,
    devices: Vec<NightDevice>,
    utc_offset_min: i32,
    intervals: Vec<Interval>,
    running: Vec<(Running, NightUse, jiff::Timestamp)>,
    frames: Vec<NightFrame>,
    focus: Vec<(Uuid, NightFocus)>,
    targets: Vec<TargetNote>,
}

/// What a step of the sequence is used for. Containers and conditions have no use of their own.
fn step_use(step: &str) -> Option<NightUse> {
    let kind = step.split(' ').next().unwrap_or_default();
    let (group, name) = kind.split_once('.')?;
    Some(match (group, name) {
        ("autofocus", _) => NightUse::Autofocus,
        ("trigger", name) if name.starts_with("autofocus") => NightUse::Autofocus,
        ("trigger", "meridianFlip" | "programmableMeridianFlip") => NightUse::Flip,
        ("plateSolve" | "rotator", _)
        | ("trigger", "centerAfterDrift")
        | ("mount", "slew" | "slewAltAz") => NightUse::Centering,
        ("guider", _) | ("trigger", "ditherAfterExposures" | "restoreGuiding") => NightUse::Guiding,
        ("safety", _) | ("trigger", "triggerOnUnsafe") => NightUse::Unsafe,
        ("utility", name) if name.starts_with("wait") => NightUse::Waiting,
        ("peer", name) if name.starts_with("wait") => NightUse::Waiting,
        ("flatDevice", name) if name.ends_with("Flat") || name.ends_with("Exposure") => {
            NightUse::Calibration
        }
        (
            "camera" | "dome" | "flatDevice" | "equipment" | "mount" | "switch" | "focuser"
            | "filterWheel",
            _,
        )
        | ("trigger", "reconnect" | "reconnectOnDownloadFailure" | "synchronizeDome") => {
            NightUse::Devices
        }
        _ => return None,
    })
}

/// What a job of a client is used for.
fn job_use(kind: &str) -> Option<NightUse> {
    Some(match kind {
        "autofocus.run" => NightUse::Autofocus,
        "mount.flip" | "mount.meridianFlip" => NightUse::Flip,
        _ if kind.to_ascii_lowercase().contains("center") => NightUse::Centering,
        "mount.slew" => NightUse::Centering,
        "guider.guide" | "guider.dither" | "guider.settle" => NightUse::Guiding,
        _ if kind.starts_with("flats.") => NightUse::Calibration,
        _ => return None,
    })
}

fn j2000(c: &Equatorial) -> Option<(f64, f64)> {
    (c.epoch == Epoch::J2000 && c.ra.deg().is_finite() && c.dec.deg().is_finite())
        .then(|| (c.ra.wrap_0_360().deg(), c.dec.deg()))
}

impl Course {
    pub(super) fn new(at: jiff::Timestamp) -> Self {
        let offset =
            jiff::tz::TimeZone::try_system().map_or(0, |zone| zone.to_offset(at).seconds() / 60);
        Self {
            utc_offset_min: offset,
            ..Self::default()
        }
    }

    /// Remember the profile and every device that was ever connected.
    pub(super) fn add_rig(&mut self, profile: Option<String>, devices: Vec<NightDevice>) {
        if profile.is_some() {
            self.profile = profile;
        }
        for device in devices {
            if self.devices.len() < 64 && !self.devices.contains(&device) {
                self.devices.push(device);
            }
        }
    }

    fn add(
        &mut self,
        kind: NightUse,
        from: jiff::Timestamp,
        to: jiff::Timestamp,
        target: Option<u32>,
    ) {
        if to > from && self.intervals.len() < INTERVALS_MAX {
            self.intervals.push(Interval {
                kind,
                from,
                to,
                target,
            });
        }
    }

    /// Ferrosky did not run between the two instants.
    pub(super) fn offline(&mut self, from: jiff::Timestamp, to: jiff::Timestamp) {
        for (_, kind, start) in std::mem::take(&mut self.running) {
            self.add(kind, start, from, None);
        }
        self.add(NightUse::Offline, from, to, None);
    }

    fn begin(&mut self, what: Running, kind: NightUse, at: jiff::Timestamp) {
        self.end(what, at);
        if self.running.len() < 256 {
            self.running.push((what, kind, at));
        }
    }

    fn end(&mut self, what: Running, at: jiff::Timestamp) {
        if let Some(index) = self.running.iter().position(|(r, _, _)| *r == what) {
            let (_, kind, from) = self.running.swap_remove(index);
            self.add(kind, from, at, None);
        }
    }

    /// The safety monitor changed its verdict.
    pub(super) fn safety(&mut self, at: jiff::Timestamp, safe: bool) {
        if safe {
            self.end(Running::Unsafe, at);
        } else {
            self.begin(Running::Unsafe, NightUse::Unsafe, at);
        }
    }

    /// A frame was saved. `target` is its index in the report, for light frames.
    pub(super) fn add_frame(&mut self, record: &ImageRecord, target: Option<u32>) {
        let from = record.captured_at;
        let to = from.checked_add(record.exposure).unwrap_or(from);
        let Some(target) = target else {
            if !matches!(record.image_type, ImageType::Light | ImageType::Snapshot) {
                self.add(NightUse::Calibration, from, to, None);
            }
            return;
        };
        self.add(NightUse::Exposure, from, to, Some(target));

        let meta = &record.meta;
        let coordinates = meta.target.coordinates.as_ref().and_then(j2000);
        let pointing = meta.telescope.coordinates.as_ref().and_then(j2000);
        let index = target as usize;
        if index == self.targets.len() {
            self.targets.push(TargetNote {
                first: from,
                last: to,
                ra_deg: None,
                dec_deg: None,
                position_angle_deg: None,
                best: None,
            });
        }
        let hfr = record
            .stars
            .and_then(|s| s.hfr_px)
            .filter(|v| v.is_finite());
        if let Some(note) = self.targets.get_mut(index) {
            note.first = note.first.min(from);
            note.last = note.last.max(to);
            // Without coordinates of the target, where the telescope pointed first is close enough.
            if let Some((ra, dec)) = coordinates.or(pointing.filter(|_| note.ra_deg.is_none())) {
                note.ra_deg = Some(ra);
                note.dec_deg = Some(dec);
            }
            note.position_angle_deg = meta.target.position_angle_deg.or(note.position_angle_deg);
            let sharpness = hfr.unwrap_or(f64::MAX);
            if note.best.is_none_or(|(_, best)| sharpness <= best) {
                note.best = Some((record.id, sharpness));
            }
        }
        if self.frames.len() >= FRAMES_MAX {
            return;
        }
        let finite = |v: Option<f64>| v.filter(|v| v.is_finite());
        self.frames.push(NightFrame {
            at: Timestamp(from),
            target,
            filter: record.filter.clone(),
            exposure_s: record.exposure.as_secs_f64(),
            hfr_px: hfr,
            fwhm_px: finite(record.stars.and_then(|s| s.fwhm_px)),
            eccentricity: finite(record.stars.and_then(|s| s.eccentricity)),
            stars: record.stars.map(|s| s.count),
            background: finite(record.stats.as_ref().map(|s| s.median)),
            guiding_arcsec: finite(meta.image.guider_rms.as_ref().map(|r| r.total_arcsec))
                .filter(|v| *v > 0.0),
            altitude_deg: finite(meta.telescope.alt_az.as_ref().map(|h| h.alt.deg())),
            sensor_c: finite(record.sensor_temperature_c),
            temperature_c: finite(meta.focuser.temperature_c)
                .or_else(|| finite(meta.weather.temperature)),
            focuser_position: meta.focuser.position,
            blurred: false,
            few_stars: false,
        });
    }

    /// Follow one event. Frames and the safety monitor come through their own calls.
    pub(super) fn apply(&mut self, stamped: &Stamped<Event>, step: &StepFn) {
        let at = stamped.at;
        match &stamped.event {
            Event::SequenceNode { id, state } => {
                if state.status == NodeStatus::Running {
                    if let Some(kind) = step(*id).as_deref().and_then(step_use) {
                        self.begin(Running::Step(*id), kind, at);
                    }
                } else {
                    self.end(Running::Step(*id), at);
                }
            }
            Event::Equipment(event) => match event {
                EquipmentEvent::SlewStarted { .. } => {
                    self.begin(Running::Slew, NightUse::Centering, at);
                }
                EquipmentEvent::SlewFinished { .. } => self.end(Running::Slew, at),
                EquipmentEvent::FlipStarted => self.begin(Running::Flip, NightUse::Flip, at),
                EquipmentEvent::FlipFinished => self.end(Running::Flip, at),
                _ => {}
            },
            Event::Guider(event) => {
                if let GuiderEvent::Notification(note) = event.as_ref() {
                    match note {
                        GuiderNotification::SettleBegin { .. } => {
                            self.begin(Running::Settle, NightUse::Guiding, at);
                        }
                        GuiderNotification::SettleDone(_) => self.end(Running::Settle, at),
                        _ => {}
                    }
                }
            }
            Event::AutofocusFit(event) => {
                let focus = NightFocus {
                    at: Timestamp(at),
                    position: event.fit.position,
                    value: event.fit.value,
                    r_squared: event.fit.r_squared,
                };
                if ![focus.position, focus.value, focus.r_squared]
                    .iter()
                    .all(|v| v.is_finite())
                {
                    return;
                }
                if let Some(known) = self.focus.iter_mut().find(|(id, _)| *id == event.run_id) {
                    known.1 = focus;
                } else if self.focus.len() < FOCUS_MAX {
                    self.focus.push((event.run_id, focus));
                }
            }
            Event::Job(JobEvent::Finished(job)) => self.add_job(job),
            _ => {}
        }
    }

    fn add_job(&mut self, job: &JobSnapshot) {
        if let (Some(kind), Some(from), Some(to)) =
            (job_use(job.kind), job.started_at, job.finished_at)
        {
            self.add(kind, from, to, None);
        }
    }

    /// The frame that represents each target.
    pub(super) fn pictures(&self) -> Vec<Option<Uuid>> {
        self.targets
            .iter()
            .map(|t| t.best.map(|(id, _)| id))
            .collect()
    }

    /// The finished details. Altitudes, pictures and earlier sessions are added by the caller.
    pub(super) fn finish(
        mut self,
        opened: jiff::Timestamp,
        closed: jiff::Timestamp,
    ) -> NightDetails {
        for (_, kind, from) in std::mem::take(&mut self.running) {
            self.add(kind, from, closed, None);
        }
        // The first exposure begins before its event opens a session.
        let start = self
            .intervals
            .iter()
            .map(|i| i.from)
            .fold(opened, jiff::Timestamp::min)
            .max(opened.checked_sub(LEAD).unwrap_or(opened));
        let pieces = sweep(&self.intervals, start, closed);
        let mut seconds: BTreeMap<NightUse, f64> = BTreeMap::new();
        for piece in &pieces {
            *seconds.entry(piece.kind).or_default() += length(piece.from, piece.to);
        }
        let total = length(start, closed);
        let lost: f64 = [NightUse::Unsafe, NightUse::Offline]
            .iter()
            .filter_map(|kind| seconds.get(kind))
            .sum();
        let exposed = seconds.get(&NightUse::Exposure).copied().unwrap_or(0.0);
        let mut time: Vec<NightTime> = seconds
            .iter()
            .map(|(kind, seconds)| NightTime {
                kind: *kind,
                seconds: *seconds,
                count: self.occurrences(*kind),
            })
            .collect();
        time.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
        self.frames.sort_by_key(|f| f.at.0);
        mark(&mut self.frames);

        let targets = self
            .targets
            .iter()
            .enumerate()
            .map(|(index, note)| NightTarget {
                first_at: Timestamp(note.first),
                last_at: Timestamp(note.last),
                ra_deg: note.ra_deg,
                dec_deg: note.dec_deg,
                position_angle_deg: note.position_angle_deg,
                quality: quality(self.frames.iter().filter(|f| f.target as usize == index)),
                altitude: Vec::new(),
                picture: false,
                history: Vec::new(),
                total_exposure_s: 0.0,
                total_by_filter: BTreeMap::new(),
            })
            .collect();
        NightDetails {
            profile: self.profile,
            utc_offset_min: self.utc_offset_min,
            devices: self.devices,
            time,
            yield_share: (total - lost > 1.0).then(|| (exposed / (total - lost)).clamp(0.0, 1.0)),
            spans: join(pieces, total),
            quality: quality(self.frames.iter()),
            frames: self.frames,
            autofocus: self.focus.into_iter().map(|(_, focus)| focus).collect(),
            targets,
        }
    }

    /// How often something happened: overlapping intervals of one kind count once.
    fn occurrences(&self, kind: NightUse) -> u32 {
        if kind == NightUse::Other {
            return 0;
        }
        if kind == NightUse::Exposure {
            return u32::try_from(self.intervals.iter().filter(|i| i.kind == kind).count())
                .unwrap_or(u32::MAX);
        }
        let mut of_kind: Vec<_> = self
            .intervals
            .iter()
            .filter(|i| i.kind == kind)
            .map(|i| (i.from, i.to))
            .collect();
        of_kind.sort_unstable();
        let (mut count, mut end) = (0, None);
        for (from, to) in of_kind {
            if end.is_none_or(|end| from > end) {
                count += 1;
            }
            end = Some(end.map_or(to, |end: jiff::Timestamp| end.max(to)));
        }
        count
    }
}

fn length(from: jiff::Timestamp, to: jiff::Timestamp) -> f64 {
    to.duration_since(from).as_secs_f64()
}

/// Cut `start..end` into pieces of one use each, without gaps and overlaps.
fn sweep(intervals: &[Interval], start: jiff::Timestamp, end: jiff::Timestamp) -> Vec<Interval> {
    // (instant, opens, interval); closings come first so that a touching pair does not overlap.
    let mut edges: Vec<(jiff::Timestamp, bool, usize)> = Vec::with_capacity(intervals.len() * 2);
    for (index, interval) in intervals.iter().enumerate() {
        let (from, to) = (interval.from.max(start), interval.to.min(end));
        if to > from {
            edges.push((from, true, index));
            edges.push((to, false, index));
        }
    }
    edges.sort_unstable();
    let mut active: std::collections::BTreeSet<(NightUse, usize)> =
        std::collections::BTreeSet::new();
    let mut pieces: Vec<Interval> = Vec::new();
    let mut at = start;
    let mut push = |from, to, active: &std::collections::BTreeSet<(NightUse, usize)>| {
        if to <= from {
            return;
        }
        let (kind, target) = active
            .first()
            .map_or((NightUse::Other, None), |(kind, index)| {
                (*kind, intervals[*index].target)
            });
        match pieces.last_mut() {
            Some(last) if last.kind == kind && last.target == target => last.to = to,
            _ => pieces.push(Interval {
                kind,
                from,
                to,
                target,
            }),
        }
    };
    for (instant, opens, index) in edges {
        push(at, instant, &active);
        at = at.max(instant);
        let key = (intervals[index].kind, index);
        if opens {
            active.insert(key);
        } else {
            active.remove(&key);
        }
    }
    push(at, end, &active);
    pieces
}

/// Spans for a time band: exposures of a target with short gaps become one, and stretches too
/// short to see join the span before them.
fn join(pieces: Vec<Interval>, total: f64) -> Vec<NightSpan> {
    let shortest = (total / 400.0).max(1.0);
    let mut spans: Vec<NightSpan> = Vec::new();
    // A gap inside a series of exposures waits here until the next exposure decides about it.
    let mut gap: Vec<NightSpan> = Vec::new();
    for piece in pieces {
        let span = NightSpan {
            kind: piece.kind,
            target: piece.target,
            from: Timestamp(piece.from),
            to: Timestamp(piece.to),
        };
        if span.kind == NightUse::Exposure {
            let gap_s = gap
                .first()
                .map_or(0.0, |first| length(first.from.0, span.from.0));
            match spans.last_mut() {
                Some(last)
                    if last.kind == NightUse::Exposure
                        && last.target == span.target
                        && gap_s <= JOIN_S
                        && gap
                            .iter()
                            .all(|g| matches!(g.kind, NightUse::Other | NightUse::Guiding)) =>
                {
                    last.to = span.to;
                    gap.clear();
                }
                _ => {
                    spans.append(&mut gap);
                    spans.push(span);
                }
            }
        } else {
            gap.push(span);
        }
    }
    spans.append(&mut gap);

    let mut out: Vec<NightSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        match out.last_mut() {
            Some(last)
                if (last.kind == span.kind && last.target == span.target)
                    || length(span.from.0, span.to.0) < shortest =>
            {
                last.to = span.to;
            }
            _ => out.push(span),
        }
    }
    out
}

/// Mark the frames that stand out from the others of their target and filter.
fn mark(frames: &mut [NightFrame]) {
    let mut groups: BTreeMap<(u32, Option<String>), Vec<usize>> = BTreeMap::new();
    for (index, frame) in frames.iter().enumerate() {
        groups
            .entry((frame.target, frame.filter.clone()))
            .or_default()
            .push(index);
    }
    for group in groups.values().filter(|group| group.len() >= GROUP_MIN) {
        let typical = |value: fn(&NightFrame) -> Option<f64>| {
            let values: Vec<f64> = group.iter().filter_map(|i| value(&frames[*i])).collect();
            super::recorder::median(&values).filter(|median| *median > 0.0)
        };
        let hfr = typical(|f| f.hfr_px);
        let stars = typical(|f| f.stars.map(f64::from));
        for index in group {
            let frame = &mut frames[*index];
            frame.blurred = hfr
                .zip(frame.hfr_px)
                .is_some_and(|(typical, own)| own > typical * BLURRED_FACTOR);
            frame.few_stars = stars
                .zip(frame.stars)
                .is_some_and(|(typical, own)| f64::from(own) < typical * FEW_STARS_SHARE);
        }
    }
}

fn range(values: impl Iterator<Item = Option<f64>>) -> Option<NightRange> {
    let mut values: Vec<f64> = values.flatten().filter(|v| v.is_finite()).collect();
    let median = super::recorder::median(&values)?;
    values.sort_by(f64::total_cmp);
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let variation = (values.len() > 1 && mean.abs() > f64::EPSILON).then(|| {
        let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0);
        variance.sqrt() / mean.abs()
    });
    Some(NightRange {
        min: values[0],
        max: values[values.len() - 1],
        median,
        variation,
    })
}

fn quality<'a>(frames: impl Iterator<Item = &'a NightFrame>) -> NightQuality {
    let frames: Vec<&NightFrame> = frames.collect();
    let of = |value: fn(&NightFrame) -> Option<f64>| range(frames.iter().map(|f| value(f)));
    NightQuality {
        hfr_px: of(|f| f.hfr_px),
        fwhm_px: of(|f| f.fwhm_px),
        eccentricity: of(|f| f.eccentricity),
        stars: of(|f| f.stars.map(f64::from)),
        background: of(|f| f.background),
        guiding_arcsec: of(|f| f.guiding_arcsec),
    }
}

/// Instants for an altitude curve from an hour before the session to an hour after it.
pub(super) fn curve_times(
    opened: jiff::Timestamp,
    closed: jiff::Timestamp,
) -> Vec<jiff::Timestamp> {
    let hour = jiff::SignedDuration::from_hours(1);
    let from = opened.checked_sub(hour).unwrap_or(opened);
    let to = closed.checked_add(hour).unwrap_or(closed);
    let step = (length(from, to) / 60.0).max(300.0);
    let mut out = Vec::new();
    let mut at = from;
    while at < to && out.len() < 200 {
        out.push(at);
        at = at
            .checked_add(jiff::SignedDuration::from_secs_f64(step))
            .unwrap_or(to);
    }
    out.push(to);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_sequencer::runtime::NodeState;

    fn at(seconds: i64) -> jiff::Timestamp {
        jiff::Timestamp::from_second(1_800_000_000 + seconds).unwrap()
    }

    fn event(seconds: i64, event: Event) -> Stamped<Event> {
        Stamped {
            seq: 1,
            at: at(seconds),
            event,
        }
    }

    fn total(details: &NightDetails) -> f64 {
        details.time.iter().map(|t| t.seconds).sum()
    }

    fn seconds(details: &NightDetails, kind: NightUse) -> f64 {
        details
            .time
            .iter()
            .find(|t| t.kind == kind)
            .map_or(0.0, |t| t.seconds)
    }

    #[test]
    fn overlapping_steps_share_the_time_without_counting_it_twice() {
        let mut course = Course::new(at(0));
        course.add(NightUse::Centering, at(0), at(100), None);
        course.add(NightUse::Exposure, at(120), at(420), Some(0));
        course.add(NightUse::Exposure, at(425), at(725), Some(0));
        // An autofocus trigger with a slew inside, and a settle that reaches into an exposure.
        course.add(NightUse::Autofocus, at(725), at(845), None);
        course.add(NightUse::Centering, at(740), at(760), None);
        course.add(NightUse::Guiding, at(845), at(870), None);
        course.add(NightUse::Exposure, at(860), at(1160), Some(0));
        let details = course.finish(at(0), at(1200));
        assert!((total(&details) - 1200.0).abs() < 1e-6, "{details:?}");
        assert!((seconds(&details, NightUse::Exposure) - 900.0).abs() < 1e-6);
        assert!((seconds(&details, NightUse::Autofocus) - 120.0).abs() < 1e-6);
        assert!((seconds(&details, NightUse::Centering) - 100.0).abs() < 1e-6);
        assert!((seconds(&details, NightUse::Guiding) - 15.0).abs() < 1e-6);
        assert!((details.yield_share.unwrap() - 0.75).abs() < 1e-6);
        assert_eq!(details.time[0].kind, NightUse::Exposure);
        assert_eq!(details.time[0].count, 3);
        // The band has no gaps, and the two exposures 5 s apart are one span.
        assert_eq!(details.spans.first().unwrap().from.0, at(0));
        assert_eq!(details.spans.last().unwrap().to.0, at(1200));
        assert!(details.spans.windows(2).all(|w| w[0].to == w[1].from));
        let exposures = details
            .spans
            .iter()
            .filter(|s| s.kind == NightUse::Exposure)
            .count();
        assert_eq!(exposures, 2, "{:?}", details.spans);
    }

    #[test]
    fn unsafe_and_offline_time_does_not_lower_the_yield() {
        let mut course = Course::new(at(0));
        course.add(NightUse::Exposure, at(0), at(500), Some(0));
        course.safety(at(500), false);
        course.safety(at(700), true);
        course.offline(at(700), at(900));
        course.add(NightUse::Exposure, at(900), at(1000), Some(0));
        let details = course.finish(at(0), at(1000));
        assert!(
            (details.yield_share.unwrap() - 1.0).abs() < 1e-6,
            "{details:?}"
        );
        assert!((seconds(&details, NightUse::Unsafe) - 200.0).abs() < 1e-6);
        assert!((seconds(&details, NightUse::Offline) - 200.0).abs() < 1e-6);
    }

    #[test]
    fn steps_of_the_sequence_are_sorted_by_their_kind() {
        let (focus, exposure) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let step: StepFn = Arc::new(move |id| {
            Some(
                if id == focus {
                    "trigger.autofocusAfterTime"
                } else {
                    "imaging.takeExposure \"L\""
                }
                .to_owned(),
            )
        });
        let mut course = Course::new(at(0));
        for (seconds, id, status) in [
            (0, exposure, NodeStatus::Running),
            (10, focus, NodeStatus::Running),
            (70, focus, NodeStatus::Finished),
            (100, exposure, NodeStatus::Finished),
        ] {
            let state = NodeState::new(status, 1);
            course.apply(&event(seconds, Event::SequenceNode { id, state }), &step);
        }
        let details = course.finish(at(0), at(100));
        assert!((seconds(&details, NightUse::Autofocus) - 60.0).abs() < 1e-6);
        assert!((seconds(&details, NightUse::Other) - 40.0).abs() < 1e-6);
        for (step, kind) in [
            ("trigger.meridianFlip", NightUse::Flip),
            ("plateSolve.center \"M 31\"", NightUse::Centering),
            ("trigger.ditherAfterExposures", NightUse::Guiding),
            ("safety.waitUntilSafe", NightUse::Unsafe),
            ("utility.waitForTime", NightUse::Waiting),
            ("flatDevice.skyFlat", NightUse::Calibration),
            ("camera.coolCamera", NightUse::Devices),
        ] {
            assert_eq!(step_use(step), Some(kind), "{step}");
        }
        assert_eq!(step_use("container.deepSkyObject \"M 31\""), None);
    }

    #[test]
    fn frames_stand_out_from_their_own_filter_only() {
        let frame = |seconds, filter: &str, hfr, stars| NightFrame {
            at: Timestamp(at(seconds)),
            target: 0,
            filter: Some(filter.to_owned()),
            exposure_s: 60.0,
            hfr_px: Some(hfr),
            fwhm_px: None,
            eccentricity: None,
            stars: Some(stars),
            background: None,
            guiding_arcsec: None,
            altitude_deg: None,
            sensor_c: None,
            temperature_c: None,
            focuser_position: None,
            blurred: false,
            few_stars: false,
        };
        let mut frames = vec![
            frame(0, "L", 2.0, 400),
            frame(1, "L", 2.1, 390),
            frame(2, "L", 2.9, 380),
            frame(3, "L", 2.0, 100),
            frame(4, "L", 2.0, 410),
            // Few stars are normal for this filter, and two frames are no group.
            frame(5, "Ha", 3.5, 40),
            frame(6, "Ha", 2.0, 10),
        ];
        mark(&mut frames);
        let marks: Vec<_> = frames.iter().map(|f| (f.blurred, f.few_stars)).collect();
        let none = (false, false);
        assert_eq!(
            marks,
            [none, none, (true, false), (false, true), none, none, none]
        );
    }

    #[test]
    fn ranges_have_a_variation_only_with_several_values() {
        let one = range([Some(2.0), None].into_iter()).unwrap();
        assert_eq!((one.min, one.max, one.variation), (2.0, 2.0, None));
        let two = range([Some(1.0), Some(3.0)].into_iter()).unwrap();
        assert!((two.median - 2.0).abs() < 1e-9);
        assert!((two.variation.unwrap() - 0.5_f64.sqrt()).abs() < 1e-9);
        assert!(range(std::iter::empty()).is_none());
    }

    #[test]
    fn a_curve_covers_the_session_with_an_hour_around_it() {
        let times = curve_times(at(0), at(7200));
        assert_eq!(times.first(), Some(&at(-3600)));
        assert_eq!(times.last(), Some(&at(10_800)));
        assert!(times.len() > 40 && times.len() <= 201);
    }
}
