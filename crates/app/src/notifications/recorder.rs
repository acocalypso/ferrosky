// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The session recorder: builds a [`SessionReport`] incrementally from bus events.
//!
//! A session opens at the start of a sequence run, or at the first saved light frame, and closes
//! at the end of the run, by hand or at astronomical dawn. Everything here is plain state: the
//! task that feeds it and stores the result lives in the parent module.

use crate::events::Event;
use crate::jobs::{JobEvent, JobOutcome, JobStateKind};
use ferrosky_core::bus::Stamped;
use ferrosky_core::meta::ImageType;
use ferrosky_equipment::{DisconnectReason, EquipmentEvent};
use ferrosky_guiding::GuiderNotification;
use ferrosky_imaging::{ImageRecord, ImagingEvent};
use ferrosky_proto::{
    NightDevice, ReportAutofocus, ReportCloseReason, ReportEvent, ReportFilter, ReportFlips,
    ReportGuiding, ReportSafety, ReportTarget, ReportTotals, SessionReport, Timestamp,
};
use ferrosky_sequencer::runtime::{NodeStatus, RunStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

use super::night::{Course, StepFn};

/// Most entries of a report's timeline.
const TIMELINE_MAX: usize = 200;
/// Most per-frame samples kept for a median.
const SAMPLES_MAX: usize = 20_000;

/// What the caller has to do after an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Applied {
    /// Nothing.
    Nothing,
    /// Close the session for this reason (after the save queue has drained).
    Close(ReportCloseReason),
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct FilterAcc {
    filter: Option<String>,
    frames: u32,
    exposure_s: f64,
    hfr: Vec<f64>,
    stars: Vec<f64>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct TargetAcc {
    name: Option<String>,
    frames: u32,
    exposure_s: f64,
    filters: Vec<FilterAcc>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct GuideAcc {
    steps: u64,
    scaled: u64,
    sum_ra2: f64,
    sum_dec2: f64,
    px: u64,
    px_ra2: f64,
    px_dec2: f64,
    star_lost: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Open {
    opened_at: Timestamp,
    runs: u32,
    sequence_error: Option<String>,
    images: u32,
    frame_types: BTreeMap<String, u32>,
    lights: u32,
    exposure_s: f64,
    hfr: Vec<f64>,
    stars: Vec<f64>,
    targets: Vec<TargetAcc>,
    guide: GuideAcc,
    autofocus: ReportAutofocus,
    flips: ReportFlips,
    safety: ReportSafety,
    timeline: Vec<ReportEvent>,
    last_image: Option<Uuid>,
    course: Course,
}

impl Open {
    fn new(at: jiff::Timestamp) -> Self {
        Self {
            opened_at: Timestamp(at),
            runs: 0,
            sequence_error: None,
            images: 0,
            frame_types: BTreeMap::new(),
            lights: 0,
            exposure_s: 0.0,
            hfr: Vec::new(),
            stars: Vec::new(),
            targets: Vec::new(),
            guide: GuideAcc::default(),
            autofocus: ReportAutofocus::default(),
            flips: ReportFlips::default(),
            safety: ReportSafety::default(),
            timeline: Vec::new(),
            last_image: None,
            course: Course::new(at),
        }
    }

    fn note(&mut self, at: jiff::Timestamp, kind: &str, text: impl Into<String>) {
        if self.timeline.len() < TIMELINE_MAX {
            self.timeline.push(ReportEvent {
                at: Timestamp(at),
                kind: kind.to_owned(),
                text: text.into(),
            });
        }
    }

    /// Count a saved frame and note its place in the course of the night.
    fn add_image(&mut self, record: &ImageRecord) {
        let target = self.count_image(record);
        self.course.add_frame(record, target);
    }

    /// Returns the index of the target of a light frame.
    fn count_image(&mut self, record: &ImageRecord) -> Option<u32> {
        self.images += 1;
        *self
            .frame_types
            .entry(record.image_type.as_str().to_ascii_lowercase())
            .or_default() += 1;
        self.last_image = Some(record.id);
        if record.image_type != ImageType::Light {
            return None;
        }
        let exposure = record.exposure.as_secs_f64();
        let hfr = record.stars.and_then(|s| s.hfr_px);
        let stars = record.stars.map(|s| f64::from(s.count));
        self.lights += 1;
        self.exposure_s += exposure;
        push_sample(&mut self.hfr, hfr);
        push_sample(&mut self.stars, stars);

        let same = |a: &Option<String>, b: &Option<String>| match (a, b) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            (None, None) => true,
            _ => false,
        };
        let position = self
            .targets
            .iter()
            .position(|t| same(&t.name, &record.target_name))
            .unwrap_or_else(|| {
                self.targets.push(TargetAcc {
                    name: record.target_name.clone(),
                    ..TargetAcc::default()
                });
                self.targets.len() - 1
            });
        let target = &mut self.targets[position];
        target.frames += 1;
        target.exposure_s += exposure;
        let index = target
            .filters
            .iter()
            .position(|f| same(&f.filter, &record.filter))
            .unwrap_or_else(|| {
                target.filters.push(FilterAcc {
                    filter: record.filter.clone(),
                    ..FilterAcc::default()
                });
                target.filters.len() - 1
            });
        let filter = &mut target.filters[index];
        filter.frames += 1;
        filter.exposure_s += exposure;
        push_sample(&mut filter.hfr, hfr);
        push_sample(&mut filter.stars, stars);
        u32::try_from(position).ok()
    }

    fn add_step(&mut self, step: &ferrosky_guiding::GuideStepRecord) {
        let guide = &mut self.guide;
        guide.steps += 1;
        if let Some(scale) = step.pixel_scale_arcsec.filter(|scale| *scale > 0.0) {
            guide.scaled += 1;
            guide.sum_ra2 += (step.ra_distance_raw * scale).powi(2);
            guide.sum_dec2 += (step.dec_distance_raw * scale).powi(2);
        } else {
            guide.px += 1;
            guide.px_ra2 += step.ra_distance_raw.powi(2);
            guide.px_dec2 += step.dec_distance_raw.powi(2);
        }
    }

    fn finish(
        self,
        id: Uuid,
        closed_at: jiff::Timestamp,
        reason: ReportCloseReason,
    ) -> SessionReport {
        let guide = &self.guide;
        let (count, ra2, dec2, unit) = if guide.scaled > 0 {
            (guide.scaled, guide.sum_ra2, guide.sum_dec2, "arcsec")
        } else {
            (guide.px, guide.px_ra2, guide.px_dec2, "px")
        };
        let rms = |sum: f64| (count > 0).then(|| (sum / count as f64).sqrt());
        let guiding = ReportGuiding {
            steps: guide.steps,
            rms_ra: rms(ra2),
            rms_dec: rms(dec2),
            rms_total: rms(ra2 + dec2),
            unit: unit.to_owned(),
            star_lost: guide.star_lost,
        };
        SessionReport {
            id,
            opened_at: self.opened_at,
            closed_at: Timestamp(closed_at),
            close_reason: reason,
            sequence_runs: self.runs,
            sequence_error: (reason == ReportCloseReason::SequenceFailed)
                .then_some(self.sequence_error)
                .flatten(),
            totals: ReportTotals {
                images: self.images,
                lights: self.lights,
                exposure_s: self.exposure_s,
                median_hfr_px: median(&self.hfr),
                median_stars: median(&self.stars),
                frame_types: self.frame_types,
            },
            targets: self
                .targets
                .into_iter()
                .map(|t| ReportTarget {
                    name: t.name,
                    frames: t.frames,
                    exposure_s: t.exposure_s,
                    filters: t
                        .filters
                        .into_iter()
                        .map(|f| ReportFilter {
                            median_hfr_px: median(&f.hfr),
                            median_stars: median(&f.stars),
                            filter: f.filter,
                            frames: f.frames,
                            exposure_s: f.exposure_s,
                        })
                        .collect(),
                })
                .collect(),
            guiding,
            autofocus: self.autofocus,
            flips: self.flips,
            safety: self.safety,
            timeline: self.timeline,
            last_image_id: self.last_image,
            details: Some(Box::new(self.course.finish(self.opened_at.0, closed_at))),
        }
    }
}

fn push_sample(samples: &mut Vec<f64>, value: Option<f64>) {
    if let Some(value) = value.filter(|v| v.is_finite())
        && samples.len() < SAMPLES_MAX
    {
        samples.push(value);
    }
}

/// Median of the samples; the mean of the two middle values for an even count.
pub(super) fn median(samples: &[f64]) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    Some(if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        f64::midpoint(sorted[mid - 1], sorted[mid])
    })
}

/// An open session as it is kept on disk, so that a crash or a restart loses at most the last
/// seconds of it.
#[derive(Serialize, Deserialize)]
pub(super) struct Checkpoint {
    /// When it was written.
    pub(super) at: jiff::Timestamp,
    /// The Sun was below -18 degrees during the session.
    pub(super) was_dark: Option<bool>,
    open: Open,
}

impl Checkpoint {
    /// The frame that represents each target.
    pub(super) fn pictures(&self) -> Vec<Option<Uuid>> {
        self.open.course.pictures()
    }

    /// Finish a session nobody continued.
    pub(super) fn into_report(self, id: Uuid) -> Option<SessionReport> {
        let mut open = self.open;
        if open.runs == 0 && open.images == 0 {
            return None;
        }
        let reason = if open.runs > 0 {
            open.sequence_error = Some("Ferrosky stopped before the sequence ended".to_owned());
            ReportCloseReason::SequenceFailed
        } else {
            ReportCloseReason::Dawn
        };
        Some(open.finish(id, self.at, reason))
    }
}

/// The incremental report builder. At most one session is open.
pub(super) struct Recorder {
    open: Option<Open>,
    safety: super::SafetyFn,
    step: StepFn,
    last_safe: Option<bool>,
    /// The session comes from a checkpoint and nothing was recorded since: when Ferrosky stopped
    /// and when it started again.
    gap: Option<(jiff::Timestamp, jiff::Timestamp)>,
}

impl Recorder {
    pub(super) fn new(safety: super::SafetyFn, step: StepFn) -> Self {
        Self {
            open: None,
            safety,
            step,
            last_safe: None,
            gap: None,
        }
    }

    /// A session is open.
    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The session has something worth a report: a sequence run or a saved frame.
    pub(super) fn has_content(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|o| o.runs > 0 || o.images > 0)
    }

    /// The open session for the disk, `None` when there is nothing new to keep.
    pub(super) fn checkpoint(
        &self,
        at: jiff::Timestamp,
        was_dark: Option<bool>,
    ) -> Option<Checkpoint> {
        if self.gap.is_some() || !self.has_content() {
            return None;
        }
        self.open
            .clone()
            .map(|open| Checkpoint { at, was_dark, open })
    }

    /// Continue the session of a checkpoint.
    pub(super) fn resume(&mut self, checkpoint: Checkpoint, now: jiff::Timestamp) {
        let mut open = checkpoint.open;
        open.note(
            checkpoint.at,
            "interrupted",
            "Ferrosky stopped and was started again",
        );
        self.open = Some(open);
        self.gap = Some((checkpoint.at, now.max(checkpoint.at)));
    }

    /// Remember the profile and the connected devices.
    pub(super) fn add_rig(&mut self, profile: Option<String>, devices: Vec<NightDevice>) {
        if let Some(open) = self.open.as_mut() {
            open.course.add_rig(profile, devices);
        }
    }

    /// The frame that represents each target of the open session.
    pub(super) fn pictures(&self) -> Vec<Option<Uuid>> {
        self.open
            .as_ref()
            .map_or_else(Default::default, |open| open.course.pictures())
    }

    /// Take the open session as a finished report, or `None` when nothing is open.
    pub(super) fn finish(
        &mut self,
        id: Uuid,
        closed_at: jiff::Timestamp,
        reason: ReportCloseReason,
    ) -> Option<SessionReport> {
        // Nothing happened since the restart: the session ended when Ferrosky stopped.
        let closed_at = self.gap.take().map_or(closed_at, |(stopped, _)| stopped);
        self.open
            .take()
            .map(|open| open.finish(id, closed_at, reason))
    }

    /// Drop the open session without a report.
    pub(super) fn discard(&mut self) {
        self.open = None;
        self.gap = None;
    }

    fn open_at(&mut self, at: jiff::Timestamp) -> &mut Open {
        if let Some((stopped, started)) = self.gap.take()
            && let Some(open) = self.open.as_mut()
        {
            open.course.offline(stopped, started);
        }
        if self.open.is_none() {
            let mut open = Open::new(at);
            if (self.safety)() == Some(false) {
                open.course.safety(at, false);
            }
            self.open = Some(open);
        }
        self.open.get_or_insert_with(|| Open::new(at))
    }

    /// Record one event.
    #[allow(clippy::too_many_lines)] // One flat match over the bus events.
    pub(super) fn apply(&mut self, stamped: &Stamped<Event>) -> Applied {
        let at = stamped.at;
        match &stamped.event {
            Event::SequenceState(RunStatus::Running) => {
                let open = self.open_at(at);
                open.runs += 1;
                open.sequence_error = None;
            }
            Event::SequenceState(
                status @ (RunStatus::Finished | RunStatus::Failed | RunStatus::Stopped),
            ) => {
                if self.open.as_ref().is_some_and(|o| o.runs > 0) {
                    return Applied::Close(match status {
                        RunStatus::Finished => ReportCloseReason::SequenceFinished,
                        RunStatus::Failed => ReportCloseReason::SequenceFailed,
                        _ => ReportCloseReason::SequenceStopped,
                    });
                }
            }
            Event::SequenceNode { state, .. } if state.status == NodeStatus::Failed => {
                if let (Some(open), Some(error)) = (self.open.as_mut(), &state.error) {
                    open.sequence_error = Some(error.clone());
                }
            }
            // Every failed autofocus run has its own line already.
            Event::SequenceWarning(warning)
                if warning.kind != ferrosky_proto::SequenceWarningKind::AutofocusRepeated =>
            {
                if let Some(open) = self.open.as_mut() {
                    open.note(at, warning.kind.as_str(), warning.message.clone());
                }
            }
            Event::Imaging(ImagingEvent::Saved(record)) => {
                if self.open.is_some() || record.image_type == ImageType::Light {
                    self.open_at(at).add_image(record);
                }
            }
            Event::Imaging(ImagingEvent::SaveFailed { error, .. }) => {
                if let Some(open) = self.open.as_mut() {
                    open.safety.save_failures += 1;
                    open.note(
                        at,
                        "imageSaveFailed",
                        format!("A frame could not be saved: {error}"),
                    );
                }
            }
            Event::Guider(event) => {
                if let (Some(open), crate::guider::GuiderEvent::Notification(note)) =
                    (self.open.as_mut(), event.as_ref())
                {
                    match note {
                        GuiderNotification::Step(step) => open.add_step(step),
                        GuiderNotification::StarLost(info) => {
                            open.guide.star_lost += 1;
                            open.note(
                                at,
                                "guidingLost",
                                format!("Guide star lost: {}", info.status),
                            );
                        }
                        _ => {}
                    }
                }
            }
            Event::Job(JobEvent::Finished(job)) => {
                if let Some(open) = self.open.as_mut() {
                    let message = match &job.outcome {
                        Some(JobOutcome::Failed { message, .. }) => message.as_str(),
                        _ => "",
                    };
                    match (job.kind, job.state) {
                        ("autofocus.run", JobStateKind::Succeeded) => open.autofocus.runs += 1,
                        ("autofocus.run", JobStateKind::Failed) => {
                            open.autofocus.failed += 1;
                            open.note(at, "autofocus", format!("Autofocus failed: {message}"));
                        }
                        ("mount.flip" | "mount.meridianFlip", JobStateKind::Failed) => {
                            open.flips.failed += 1;
                            open.note(at, "flip", format!("Meridian flip failed: {message}"));
                        }
                        (kind, JobStateKind::Failed)
                            if !kind.starts_with("notifications.")
                                && !kind.starts_with("sequence.") =>
                        {
                            open.safety.job_failures += 1;
                            open.note(at, "jobFailed", format!("Job {kind} failed: {message}"));
                        }
                        _ => {}
                    }
                }
            }
            Event::Equipment(event) => {
                if let Some(open) = self.open.as_mut() {
                    match event {
                        EquipmentEvent::FlipStarted => open.flips.started += 1,
                        EquipmentEvent::FlipFinished => {
                            open.flips.finished += 1;
                            open.note(at, "flip", "Meridian flip finished");
                        }
                        EquipmentEvent::Disconnected {
                            kind,
                            device_id,
                            reason: DisconnectReason::Lost,
                        } => {
                            open.safety.devices_lost += 1;
                            open.note(
                                at,
                                "deviceLost",
                                format!("{} {device_id} lost", kind.api_path()),
                            );
                        }
                        EquipmentEvent::Faulted { kind, problem, .. } => {
                            open.safety.devices_lost += 1;
                            open.note(
                                at,
                                "deviceLost",
                                format!("{} faulted: {problem}", kind.api_path()),
                            );
                        }
                        EquipmentEvent::AuxiliaryStateChanged {
                            kind: ferrosky_core::kind::DeviceKind::SafetyMonitor,
                        } => self.on_safety(at),
                        _ => {}
                    }
                }
            }
            Event::DeviceState(ferrosky_core::kind::DeviceKind::SafetyMonitor) => {
                self.on_safety(at);
            }
            _ => {}
        }
        if let Some(open) = self.open.as_mut() {
            open.course.apply(stamped, &self.step);
        }
        Applied::Nothing
    }

    fn on_safety(&mut self, at: jiff::Timestamp) {
        let Some(safe) = (self.safety)() else {
            return;
        };
        let was = self.last_safe.replace(safe);
        if was != Some(safe)
            && let Some(open) = self.open.as_mut()
        {
            open.course.safety(at, safe);
        }
        if !safe
            && was != Some(false)
            && let Some(open) = self.open.as_mut()
        {
            open.safety.unsafe_events += 1;
            open.note(
                at,
                "safetyUnsafe",
                "The safety monitor reported unsafe conditions",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::meta::ImageMetadata;
    use ferrosky_imaging::history::ImageStarMetrics;
    use std::sync::Arc;
    use std::time::Duration;

    fn stamped(event: Event) -> Stamped<Event> {
        Stamped {
            seq: 1,
            at: jiff::Timestamp::UNIX_EPOCH,
            event,
        }
    }

    fn record(
        target: &str,
        filter: &str,
        exposure_s: u64,
        hfr: f64,
        stars: u32,
        kind: ImageType,
    ) -> Event {
        Event::Imaging(ImagingEvent::Saved(Arc::new(ImageRecord {
            id: Uuid::now_v7(),
            captured_at: jiff::Timestamp::UNIX_EPOCH,
            image_type: kind,
            exposure: Duration::from_secs(exposure_s),
            filter: Some(filter.to_owned()),
            target_name: Some(target.to_owned()),
            camera_name: "cam".into(),
            width: 10,
            height: 10,
            binning: 1,
            gain: None,
            offset: None,
            sensor_temperature_c: None,
            stats: None,
            stars: Some(ImageStarMetrics {
                count: stars,
                hfr_px: Some(hfr),
                fwhm_px: None,
                eccentricity: None,
            }),
            saved: true,
            file: None,
            meta: Arc::new(ImageMetadata::default()),
        })))
    }

    fn recorder() -> Recorder {
        Recorder::new(Arc::new(|| None), Arc::new(|_| None))
    }

    #[test]
    fn counts_per_target_and_filter_with_medians() {
        let mut r = recorder();
        r.apply(&stamped(Event::SequenceState(RunStatus::Running)));
        for (filter, exposure, hfr, stars) in [
            ("L", 60, 2.0, 100),
            ("L", 60, 3.0, 120),
            ("Ha", 300, 2.5, 80),
        ] {
            r.apply(&stamped(record(
                "M 31",
                filter,
                exposure,
                hfr,
                stars,
                ImageType::Light,
            )));
        }
        r.apply(&stamped(record("M 31", "L", 10, 1.0, 5, ImageType::Dark)));
        assert_eq!(
            r.apply(&stamped(Event::SequenceState(RunStatus::Finished))),
            Applied::Close(ReportCloseReason::SequenceFinished)
        );
        let report = r
            .finish(
                Uuid::now_v7(),
                jiff::Timestamp::UNIX_EPOCH,
                ReportCloseReason::SequenceFinished,
            )
            .unwrap();
        assert_eq!(report.totals.images, 4);
        assert_eq!(report.totals.lights, 3);
        assert!((report.totals.exposure_s - 420.0).abs() < 1e-9);
        assert_eq!(report.totals.median_hfr_px, Some(2.5));
        assert_eq!(report.totals.median_stars, Some(100.0));
        assert_eq!(report.totals.frame_types["dark"], 1);
        assert_eq!(report.targets.len(), 1);
        let filters = &report.targets[0].filters;
        assert_eq!(filters[0].filter.as_deref(), Some("L"));
        assert_eq!(
            (filters[0].frames, filters[0].median_hfr_px),
            (2, Some(2.5))
        );
        assert_eq!(filters[1].frames, 1);
        assert!(!r.is_open());
    }

    #[test]
    fn a_light_frame_opens_a_session_but_a_snapshot_does_not() {
        let mut r = recorder();
        r.apply(&stamped(record("T", "L", 1, 1.0, 1, ImageType::Snapshot)));
        assert!(!r.is_open());
        r.apply(&stamped(record("T", "L", 1, 1.0, 1, ImageType::Light)));
        assert!(r.is_open() && r.has_content());
        // A sequence ending without a run in this session does not close it.
        assert_eq!(
            r.apply(&stamped(Event::SequenceState(RunStatus::Stopped))),
            Applied::Nothing
        );
    }

    #[test]
    fn guiding_rms_uses_the_pixel_scale() {
        let mut r = recorder();
        r.apply(&stamped(Event::SequenceState(RunStatus::Running)));
        let step = |ra: f64, dec: f64, scale: Option<f64>| {
            let mut s: ferrosky_guiding::GuideStepRecord =
                serde_json::from_value(serde_json::json!({
                    "seq": 1, "time": "2026-01-01T00:00:00Z", "elapsedS": 0.0, "frame": 1,
                    "dx": 0.0, "dy": 0.0, "raDistanceRaw": ra, "decDistanceRaw": dec,
                    "raDistanceGuide": 0.0, "decDistanceGuide": 0.0, "raDirection": null,
                    "raDurationMs": 0, "raLimited": false, "decDirection": null,
                    "decDurationMs": 0, "decLimited": false, "starMass": 1.0, "snr": 1.0,
                    "hfd": 1.0, "starsUsed": 1, "settling": false
                }))
                .expect("a guide step");
            s.pixel_scale_arcsec = scale;
            Event::Guider(Arc::new(crate::guider::GuiderEvent::Notification(
                GuiderNotification::Step(s),
            )))
        };
        r.apply(&stamped(step(1.0, 0.0, Some(2.0))));
        r.apply(&stamped(step(-1.0, 0.0, Some(2.0))));
        let report = r
            .finish(
                Uuid::now_v7(),
                jiff::Timestamp::UNIX_EPOCH,
                ReportCloseReason::Manual,
            )
            .unwrap();
        assert_eq!(report.guiding.steps, 2);
        assert_eq!(report.guiding.unit, "arcsec");
        assert!((report.guiding.rms_ra.unwrap() - 2.0).abs() < 1e-9);
        assert_eq!(report.guiding.rms_dec, Some(0.0));
    }

    #[test]
    fn a_checkpoint_continues_the_session_and_shows_the_gap() {
        let at = |seconds: i64| jiff::Timestamp::from_second(seconds).unwrap();
        let later = |seconds: i64, event| Stamped {
            seq: 1,
            at: at(seconds),
            event,
        };
        let mut r = recorder();
        r.apply(&later(0, Event::SequenceState(RunStatus::Running)));
        r.apply(&later(
            60,
            record("M 31", "L", 60, 2.0, 100, ImageType::Light),
        ));
        let kept = serde_json::to_vec(&r.checkpoint(at(100), Some(true)).unwrap()).unwrap();

        // The next start finds it and the sequence runs again.
        let mut r = recorder();
        r.resume(serde_json::from_slice(&kept).unwrap(), at(400));
        assert!(r.is_open() && r.has_content());
        assert!(r.checkpoint(at(410), None).is_none(), "nothing new");
        r.apply(&later(500, Event::SequenceState(RunStatus::Running)));
        r.apply(&later(
            600,
            record("M 31", "L", 60, 2.0, 100, ImageType::Light),
        ));
        let report = r
            .finish(Uuid::now_v7(), at(700), ReportCloseReason::SequenceFinished)
            .unwrap();
        assert_eq!((report.totals.lights, report.sequence_runs), (2, 2));
        assert_eq!(report.closed_at.0, at(700));
        assert_eq!(report.timeline[0].kind, "interrupted");
        let details = report.details.unwrap();
        let offline = details
            .time
            .iter()
            .find(|t| t.kind == ferrosky_proto::NightUse::Offline)
            .unwrap();
        assert!((offline.seconds - 300.0).abs() < 1e-6, "{details:?}");

        // Nothing follows: the session ended when Ferrosky stopped.
        let mut r = recorder();
        r.resume(serde_json::from_slice(&kept).unwrap(), at(400));
        let report = r
            .finish(Uuid::now_v7(), at(9000), ReportCloseReason::Dawn)
            .unwrap();
        assert_eq!(report.closed_at.0, at(100));

        let old: Checkpoint = serde_json::from_slice(&kept).unwrap();
        let report = old.into_report(Uuid::now_v7()).unwrap();
        assert_eq!(report.close_reason, ReportCloseReason::SequenceFailed);
        assert_eq!(report.totals.lights, 1);
        assert!(report.sequence_error.is_some());
    }

    #[test]
    fn median_of_even_and_empty() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
    }
}
