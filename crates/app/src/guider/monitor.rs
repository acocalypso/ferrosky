// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::collections::VecDeque;
use std::sync::{Arc, Weak};
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_guiding::{
    GuideFrameSnapshot, GuideStepRecord, Guider, GuiderAlert, GuiderError, GuiderNotification,
    GuiderSource, GuiderState, LockPosition, SettleProgress, SettleReport, SettleSpec,
    StarLostInfo,
};
use jiff::Timestamp;
use tokio::sync::broadcast;
use tokio::time::{Instant, sleep_until};
use uuid::Uuid;

use super::{GuiderEvent, GuiderServiceDeps, ServiceState, invalid, unsupported};

const STEP_CAPACITY: usize = 8192;

#[derive(Default)]
pub(super) struct Monitor {
    steps: VecDeque<GuideStepRecord>,
    last_step_seq: u64,
    pub(super) last_alert: Option<GuiderAlert>,
    pub(super) last_star_lost: Option<StarLostInfo>,
    pub(super) frame: Option<(Uuid, GuideFrameSnapshot)>,
    pub(super) manual_settle: Option<SettleProgress>,
}

impl Monitor {
    pub(super) fn steps(&self, after: u64, limit: usize) -> (Vec<GuideStepRecord>, bool) {
        let start = self.steps.partition_point(|step| step.seq <= after);
        let mut expected = after.saturating_add(1);
        let mut gap = self
            .steps
            .get(start)
            .is_some_and(|step| step.seq > expected);
        let steps = self
            .steps
            .iter()
            .skip(start)
            .take(limit)
            .cloned()
            .inspect(|step| {
                gap |= step.seq != expected;
                expected = step.seq.saturating_add(1);
            })
            .collect();
        (steps, gap)
    }

    pub(super) fn history(&self, limit: usize) -> Vec<GuideStepRecord> {
        self.steps
            .iter()
            .skip(self.steps.len().saturating_sub(limit))
            .cloned()
            .collect()
    }

    pub(super) fn last_step_seq(&self) -> u64 {
        self.last_step_seq
    }

    fn record_step(&mut self, mut step: GuideStepRecord, skipped: u64) -> GuideStepRecord {
        self.last_step_seq = self.last_step_seq.saturating_add(skipped).saturating_add(1);
        step.seq = self.last_step_seq;
        if self.steps.len() == STEP_CAPACITY {
            self.steps.pop_front();
        }
        self.steps.push_back(step.clone());
        step
    }
}

pub(super) fn spawn(
    state: Weak<ServiceState>,
    deps: Arc<GuiderServiceDeps>,
    guider: Arc<dyn Guider>,
    mut notifications: broadcast::Receiver<GuiderNotification>,
    cancel: CancellationToken,
    mut last_backend_seq: u64,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // Wait for the connecting task to install the session before publishing its events.
        if let Some(state) = state.upgrade() {
            drop(state.active.lock());
        }
        loop {
            let notification = tokio::select! {
                biased;
                result = notifications.recv() => result,
                () = cancel.cancelled() => break,
            };
            let Some(state) = state.upgrade() else { break };
            match notification {
                Ok(GuiderNotification::Step(step)) if step.seq > last_backend_seq => {
                    publish_step(&state, &deps, &mut last_backend_seq, step);
                }
                Ok(GuiderNotification::Step(_)) => {}
                Ok(GuiderNotification::FrameAvailable { .. }) => {
                    publish_frame(&state, &deps, guider.as_ref());
                }
                Ok(notification) => {
                    match &notification {
                        GuiderNotification::Alert(alert) => {
                            state.monitor.lock().last_alert = Some(alert.clone());
                        }
                        // Guiding works again: the problem before it is over.
                        GuiderNotification::SettleDone(report) if report.success => {
                            state.monitor.lock().last_alert = None;
                        }
                        GuiderNotification::StarLost(lost) => {
                            state.monitor.lock().last_star_lost = Some(lost.clone());
                        }
                        _ => {}
                    }
                    deps.events.emit(GuiderEvent::Notification(notification));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    for step in guider.steps_after(last_backend_seq, STEP_CAPACITY) {
                        publish_step(&state, &deps, &mut last_backend_seq, step);
                    }
                    publish_frame(&state, &deps, guider.as_ref());
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

fn publish_step(
    state: &ServiceState,
    deps: &GuiderServiceDeps,
    last_seq: &mut u64,
    step: GuideStepRecord,
) {
    let skipped = step.seq.saturating_sub(*last_seq).saturating_sub(1);
    *last_seq = step.seq;
    let step = state.monitor.lock().record_step(step, skipped);
    deps.events
        .emit(GuiderEvent::Notification(GuiderNotification::Step(step)));
}

fn publish_frame(state: &ServiceState, deps: &GuiderServiceDeps, guider: &dyn Guider) {
    let Some(snapshot) = guider.latest_frame() else {
        return;
    };
    let mut monitor = state.monitor.lock();
    if monitor.frame.as_ref().is_some_and(|(_, previous)| {
        previous.frame == snapshot.frame && previous.time == snapshot.time
    }) {
        return;
    }
    let (frame, time) = (snapshot.frame, snapshot.time);
    let image_id = (deps.register_frame)(snapshot.clone());
    monitor.frame = Some((image_id, snapshot));
    drop(monitor);
    deps.events.emit(GuiderEvent::Frame {
        image_id,
        frame,
        time,
    });
}

struct ManualSettle<'a> {
    state: &'a ServiceState,
    spec: SettleSpec,
    started: Instant,
    inside_since: Option<Timestamp>,
    report: SettleReport,
}

impl ManualSettle<'_> {
    fn measure(&mut self, time: Timestamp, distance: f64, locked: bool) -> SettleProgress {
        self.report.total_frames = self.report.total_frames.saturating_add(1);
        if !locked {
            self.report.dropped_frames = self.report.dropped_frames.saturating_add(1);
        }
        let time_s = if locked && distance <= self.spec.pixels {
            let begin = *self.inside_since.get_or_insert(time);
            time.duration_since(begin).as_secs_f64().max(0.0)
        } else {
            self.inside_since = None;
            0.0
        };
        let progress = SettleProgress {
            distance_px: if distance.is_finite() { distance } else { 0.0 },
            time_s,
            settle_time_s: self.spec.time_s,
            star_locked: locked,
        };
        self.report.success = self.inside_since.is_some() && time_s >= self.spec.time_s;
        self.state.monitor.lock().manual_settle = Some(progress.clone());
        progress
    }
}

impl Drop for ManualSettle<'_> {
    fn drop(&mut self) {
        self.state.monitor.lock().manual_settle = None;
    }
}

pub(super) async fn settle(
    state: &ServiceState,
    deps: &GuiderServiceDeps,
    guider: &dyn Guider,
    spec: SettleSpec,
    ct: &CancellationToken,
) -> Result<SettleReport, GuiderError> {
    if guider.source() == GuiderSource::Direct {
        return Err(unsupported("settle requires guide star measurements"));
    }
    let mut notifications = guider.notifications();
    if !guiding(guider.status().borrow().state) {
        return Err(invalid("settling requires active guiding"));
    }
    let start = Timestamp::now();
    let started = Instant::now();
    let mut settle = ManualSettle {
        state,
        spec,
        started,
        inside_since: None,
        report: SettleReport::default(),
    };
    state.monitor.lock().manual_settle = Some(SettleProgress {
        distance_px: 0.0,
        time_s: 0.0,
        settle_time_s: spec.time_s,
        star_locked: false,
    });
    deps.events
        .emit(GuiderEvent::Notification(GuiderNotification::SettleBegin {
            time: start,
        }));
    let result = wait_for_settle(&mut settle, deps, &mut notifications, spec, ct).await;
    settle.report.duration_s = started.elapsed().as_secs_f64();
    if let Err(error) = &result {
        settle.report.error = Some(error.to_string());
    }
    let report = settle.report.clone();
    drop(settle);
    deps.events
        .emit(GuiderEvent::Notification(GuiderNotification::SettleDone(
            report.clone(),
        )));
    match result {
        Err(GuiderError::Timeout(_)) | Ok(()) => Ok(report),
        Err(error) => Err(error),
    }
}

async fn wait_for_settle(
    settle: &mut ManualSettle<'_>,
    deps: &GuiderServiceDeps,
    notifications: &mut broadcast::Receiver<GuiderNotification>,
    spec: SettleSpec,
    ct: &CancellationToken,
) -> Result<(), GuiderError> {
    let deadline = settle.started + Duration::from_secs_f64(spec.timeout_s);
    while !settle.report.success {
        let event = tokio::select! {
            biased;
            () = ct.cancelled() => return Err(GuiderError::Cancelled),
            () = sleep_until(deadline) => return Err(GuiderError::Timeout("guider did not settle".into())),
            event = notifications.recv() => event,
        };
        let progress = match event {
            Ok(GuiderNotification::Step(step)) => {
                let distance = step.dx.hypot(step.dy);
                settle.measure(
                    step.time,
                    distance,
                    step.error_code.is_none() && distance.is_finite(),
                )
            }
            Ok(GuiderNotification::StarLost(lost)) => {
                settle.measure(lost.time, lost.avg_dist, false)
            }
            Ok(GuiderNotification::StateChanged {
                state: GuiderState::LostLock | GuiderState::Reacquiring,
                ..
            })
            | Err(broadcast::error::RecvError::Lagged(_)) => {
                settle.inside_since = None;
                continue;
            }
            Ok(GuiderNotification::StateChanged { state, .. }) if !guiding(state) => {
                return Err(invalid("guiding stopped before settling"));
            }
            Err(broadcast::error::RecvError::Closed) => return Err(GuiderError::NotConnected),
            _ => continue,
        };
        deps.events.emit(GuiderEvent::Notification(
            GuiderNotification::SettleProgress(progress),
        ));
    }
    Ok(())
}

fn guiding(state: GuiderState) -> bool {
    matches!(
        state,
        GuiderState::Guiding | GuiderState::LostLock | GuiderState::Reacquiring
    )
}

pub(super) fn validate_crop(size: u32) -> Result<(), GuiderError> {
    if size < 15 {
        return Err(invalid("star image size must be at least 15 pixels"));
    }
    Ok(())
}

pub(super) fn crop(
    mut frame: GuideFrameSnapshot,
    size: u32,
) -> Result<GuideFrameSnapshot, GuiderError> {
    validate_crop(size)?;
    let center = frame
        .stars
        .iter()
        .find(|star| star.is_primary)
        .map(|star| LockPosition {
            x: star.x,
            y: star.y,
        })
        .or(frame.lock_position)
        .ok_or_else(|| invalid("no guide star selected"))?;
    let size = size.min(frame.width).min(frame.height);
    if size == 0 {
        return Err(invalid("guide frame has no pixels"));
    }
    let x = crop_offset(center.x, frame.width, size);
    let y = crop_offset(center.y, frame.height, size);
    let (x_start, y_start, width, size_px) =
        (x as usize, y as usize, frame.width as usize, size as usize);
    let frame_len = width
        .checked_mul(frame.height as usize)
        .ok_or_else(|| invalid("guide frame dimensions are too large"))?;
    if frame.pixels.len() < frame_len {
        return Err(invalid("guide frame has incomplete pixel data"));
    }
    let mut pixels = Vec::with_capacity(size_px * size_px);
    for row in y_start..y_start + size_px {
        let offset = row * width + x_start;
        pixels.extend_from_slice(&frame.pixels[offset..offset + size_px]);
    }
    let x = f64::from(x);
    let y = f64::from(y);
    let side = f64::from(size);
    frame.pixels = pixels.into();
    frame.width = size;
    frame.height = size;
    frame.lock_position = frame.lock_position.and_then(|position| {
        let local = LockPosition {
            x: position.x - x,
            y: position.y - y,
        };
        ((0.0..side).contains(&local.x) && (0.0..side).contains(&local.y)).then_some(local)
    });
    frame.stars.retain_mut(|star| {
        star.x -= x;
        star.y -= y;
        (0.0..side).contains(&star.x) && (0.0..side).contains(&star.y)
    });
    Ok(frame)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "rounds to a pixel inside the u32 image dimensions"
)]
fn crop_offset(center: f64, width: u32, size: u32) -> u32 {
    (center.round() - f64::from(size / 2)).clamp(0.0, f64::from(width - size)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn star_crop_clamps_to_sensor_edge_and_preserves_stride() {
        let frame = GuideFrameSnapshot {
            frame: 1,
            time: Timestamp::UNIX_EPOCH,
            width: 20,
            height: 18,
            bit_depth: 16,
            pixels: (0..360).collect::<Vec<u16>>().into(),
            lock_position: Some(LockPosition { x: 19.0, y: 16.0 }),
            stars: Vec::new(),
        };
        let cropped = crop(frame, 15).unwrap();
        assert_eq!((cropped.width, cropped.height), (15, 15));
        assert_eq!(
            cropped.lock_position,
            Some(LockPosition { x: 14.0, y: 13.0 })
        );
        assert_eq!(cropped.pixels[0], 65);
        assert_eq!(cropped.pixels[15], 85);
        assert_eq!(cropped.pixels[224], 359);
    }

    #[test]
    fn a_lost_star_resets_the_consecutive_settle_interval() {
        let state = ServiceState::default();
        let mut settle = ManualSettle {
            state: &state,
            spec: SettleSpec {
                pixels: 1.0,
                time_s: 2.0,
                timeout_s: 5.0,
            },
            started: Instant::now(),
            inside_since: None,
            report: SettleReport::default(),
        };
        let time = |seconds| Timestamp::from_second(seconds).unwrap();
        settle.measure(time(0), 0.5, true);
        settle.measure(time(1), 0.5, false);
        settle.measure(time(2), 0.5, true);
        settle.measure(time(3), 0.5, true);
        assert!(!settle.report.success);
        settle.measure(time(4), 0.5, true);
        assert!(settle.report.success);
        assert_eq!(settle.report.total_frames, 5);
        assert_eq!(settle.report.dropped_frames, 1);
    }
}
