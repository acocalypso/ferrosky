// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Exposure and brightness searches, measured captures and safety guards.

use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

use ferrosky_core::{CancellationToken, frame::RawFrame, meta::ImageType};
use ferrosky_equipment::{CalibratorState, FlatDeviceHandle};
use ferrosky_imaging::CaptureRequest;
use ferrosky_proto::{FlatEntryRequest, FlatFrameEvent, FlatMode};
use uuid::Uuid;

use super::{
    MAX_EXPOSURE_S,
    dither::SkyDither,
    report::Reporter,
    training::{Calibration, TrainingKey},
};
use crate::CoreHandle;

/// An error of a flat acquisition step: an English message and, for errors a user can act on, a
/// stable reason id (API.md section 5.1) that clients translate.
#[derive(Clone, Debug)]
pub struct FlatError {
    message: String,
    reason: Option<&'static str>,
}

impl FlatError {
    /// Attach the stable reason id.
    #[must_use]
    pub fn with_reason(mut self, id: &'static str) -> Self {
        self.reason = Some(id);
        self
    }

    /// The English message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The stable reason id, when the error has one.
    #[must_use]
    pub fn reason(&self) -> Option<&'static str> {
        self.reason
    }
}

impl std::fmt::Display for FlatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FlatError {}

impl From<String> for FlatError {
    fn from(message: String) -> Self {
        Self {
            message,
            reason: None,
        }
    }
}

impl From<&str> for FlatError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// Share of full pixels from which a colour channel counts as clipped. Hot pixels stay below it.
const CLIPPED: f64 = 0.01;
/// Probes per frame before a search gives up.
const ATTEMPTS: u8 = 20;
/// Poll interval for device state and safety.
pub(super) const POLL: Duration = Duration::from_millis(250);

/// Capture template and limits of one entry, resolved against the connected camera.
#[derive(Clone)]
pub(super) struct Plan {
    pub capture: CaptureRequest,
    /// Whether captures abort when the safety monitor reports unsafe conditions.
    pub needs_safe: bool,
    pub exposure_low: f64,
    pub exposure_high: f64,
    pub key: TrainingKey,
}

impl Plan {
    pub(super) fn new(
        core: &CoreHandle,
        request: &FlatEntryRequest,
        template: &CaptureRequest,
        job_id: Uuid,
    ) -> Result<Self, FlatError> {
        let camera = core
            .equipment()
            .camera()
            .filter(|camera| camera.is_connected())
            .ok_or("flat acquisition requires a camera")?
            .state();
        let caps = camera
            .capabilities
            .as_ref()
            .ok_or("flat camera capabilities are unavailable")?;
        let camera_low = caps.exposure_min_s.max(f64::EPSILON);
        let camera_high = if caps.exposure_max_s > 0.0 {
            caps.exposure_max_s.min(MAX_EXPOSURE_S)
        } else {
            MAX_EXPOSURE_S
        };
        let low = request.min_exposure_s.unwrap_or(0.01).max(camera_low);
        let high = request.max_exposure_s.unwrap_or(20.0).min(camera_high);
        if low > high {
            return Err("flat exposure bounds do not overlap this camera's capabilities".into());
        }
        let fixed = request.mode == FlatMode::AutoBrightness;
        let initial = if fixed {
            request.exposure_s.unwrap_or(1.0)
        } else {
            request
                .exposure_s
                .unwrap_or_else(|| low.midpoint(high))
                .clamp(low, high)
        };
        let mut capture = template.clone();
        capture.exposure =
            Duration::try_from_secs_f64(initial).map_err(|_| "invalid flat exposure")?;
        capture.job_id = Some(job_id);
        capture.image_type = ImageType::Flat;
        if request.mode.is_dark() {
            // The filter belongs to the lookup key. Acquiring a dark should not move the wheel.
            capture.filter = None;
            capture.image_type = ImageType::DarkFlat;
        }
        let profile = core.profiles().active();
        let status = camera.status.as_ref();
        let key = TrainingKey {
            profile_id: profile.id,
            camera_id: camera.device.id.clone(),
            filter: calibration_filter(core, &profile.settings.filters, request.filter.as_deref()),
            binning: capture
                .binning
                .or_else(|| status.map(|value| value.binning)),
            gain: capture.gain.or_else(|| status.and_then(|value| value.gain)),
            offset: capture
                .offset
                .or_else(|| status.and_then(|value| value.offset)),
            readout_mode: capture
                .readout_mode
                .or_else(|| status.and_then(|value| value.readout_mode)),
        };
        Ok(Self {
            capture,
            needs_safe: request.mode == FlatMode::Sky,
            exposure_low: if fixed { initial } else { low },
            exposure_high: if fixed { initial } else { high },
            key,
        })
    }

    /// The dark-flat counterpart: same camera setting, filter wheel untouched.
    pub(super) fn dark(&self) -> Self {
        let mut plan = self.clone();
        plan.capture.filter = None;
        plan.capture.image_type = ImageType::DarkFlat;
        plan.needs_safe = false;
        plan
    }
}

fn calibration_filter(
    core: &CoreHandle,
    filters: &[ferrosky_profile::FilterSettings],
    requested: Option<&str>,
) -> Option<String> {
    let name = requested
        .map(str::to_owned)
        .or_else(|| core.equipment().filter_wheel()?.state().status?.filter_name)?;
    let id = Uuid::parse_str(&name).ok();
    filters
        .iter()
        .find(|filter| id == Some(filter.id) || filter.name.eq_ignore_ascii_case(&name))
        .map_or_else(
            || Some(name.to_lowercase()),
            |filter| Some(filter.id.to_string()),
        )
}

/// A colour channel of the camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    Red,
    Green,
    Blue,
}

impl Channel {
    /// The channel of a colour camera that reached full scale. The mean over the frame hides it,
    /// because the other channels are darker.
    fn clipped(frame: &RawFrame) -> Option<Self> {
        let pattern =
            ferrosky_image::BayerPattern::from_sensor(frame.sensor_type, frame.bayer_offset)?;
        let shares = pattern.clipped(&frame.pixels, frame.width, frame.bit_depth);
        [Self::Red, Self::Green, Self::Blue]
            .into_iter()
            .zip(shares)
            .filter(|(_, share)| *share > CLIPPED)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(channel, _)| channel)
    }

    fn error(self) -> FlatError {
        let (name, reason) = match self {
            Self::Red => ("red", "flat-red-clipped"),
            Self::Green => ("green", "flat-green-clipped"),
            Self::Blue => ("blue", "flat-blue-clipped"),
        };
        FlatError::from(format!(
            "the {name} channel is saturated in the flats: choose a lower target level"
        ))
        .with_reason(reason)
    }
}

/// What one flat exposure showed.
struct Reading {
    /// Mean as a fraction of full scale.
    level: f64,
    /// Id of the frame when it was kept.
    id: Option<Uuid>,
    /// A saturated colour channel. Such a frame is never kept.
    clipped: Option<Channel>,
}

/// One entry's measuring context.
pub(super) struct Shot<'a> {
    pub core: &'a CoreHandle,
    pub report: &'a Reporter,
    pub index: usize,
    pub plan: &'a Plan,
    pub target: f64,
    pub tolerance: f64,
    /// Frames are dark flats (no target level).
    pub dark: bool,
    /// Count kept frames as the entry's extra dark flats instead of its own frames.
    pub dark_counter: bool,
}

impl Shot<'_> {
    fn token(&self) -> &CancellationToken {
        &self.report.ctx.token
    }

    /// Expose once, measure the mean and keep the frame when it is within tolerance
    /// (`keep_any` keeps every frame). A flat with a saturated colour channel is never kept.
    /// Publishes the reading as status and `flats.frame`.
    async fn measure(
        &self,
        seconds: f64,
        brightness: Option<u32>,
        keep_any: bool,
    ) -> Result<Reading, FlatError> {
        let mut request = self.plan.capture.clone();
        request.exposure =
            Duration::try_from_secs_f64(seconds).map_err(|_| "invalid flat exposure")?;
        let target = self.target;
        let tolerance = target * self.tolerance;
        let depth = Arc::new(AtomicU8::new(16));
        let seen = Arc::clone(&depth);
        let flat = !self.dark;
        let token = self.token().child_token();
        let ((level, clipped), id) = guard_capture(
            self.core,
            self.plan.needs_safe,
            &token,
            self.core.imaging().capture_measured(
                request,
                move |frame| {
                    seen.store(frame.bit_depth, Ordering::Relaxed);
                    let level = mean_fraction(frame);
                    let clipped = flat.then(|| Channel::clipped(frame)).flatten();
                    let keep = keep_any || (level - target).abs() <= tolerance;
                    ((level, clipped), clipped.is_none() && keep)
                },
                &token,
            ),
        )
        .await?;
        let maximum = full_scale(depth.load(Ordering::Relaxed));
        let target_adu = (!self.dark).then_some(target * maximum);
        let dark = self.dark;
        let dark_counter = self.dark_counter;
        self.report.entry(self.index, |entry| {
            entry.attempts = entry.attempts.saturating_add(1);
            entry.exposure_s = Some(seconds);
            if brightness.is_some() {
                entry.brightness = brightness;
            }
            entry.adu = Some(level * maximum);
            entry.target_adu = target_adu.or(entry.target_adu);
            entry.level = Some(level);
            if let Some(id) = id {
                entry.image_ids.push(id);
                if dark_counter {
                    entry.dark_frames_done = entry.dark_frames_done.saturating_add(1);
                } else {
                    entry.frames_done = entry.frames_done.saturating_add(1);
                }
            }
        });
        self.core.emit_flat_frame(FlatFrameEvent {
            job_id: self.report.ctx.id,
            entry_index: u32::try_from(self.index).unwrap_or(u32::MAX),
            dark,
            exposure_s: seconds,
            brightness,
            adu: level * maximum,
            target_adu,
            level,
            accepted: id.is_some(),
            image_id: id,
        });
        Ok(Reading { level, id, clipped })
    }
}

fn full_scale(bit_depth: u8) -> f64 {
    f64::from((1u32 << bit_depth.clamp(1, 16)) - 1)
}

fn mean_fraction(frame: &RawFrame) -> f64 {
    let stats =
        ferrosky_image::statistics(&frame.pixels, frame.width, frame.height, frame.bit_depth);
    stats.mean / full_scale(frame.bit_depth)
}

/// Take `count` frames at a fixed exposure (trained, trained-dark and dark flats).
pub(super) async fn acquire_fixed(
    shot: &Shot<'_>,
    exposure_s: f64,
    brightness: Option<u32>,
    count: u32,
) -> Result<(), FlatError> {
    for _ in 0..count {
        let reading = shot.measure(exposure_s, brightness, true).await?;
        if let Some(channel) = reading.clipped {
            return Err(channel.error());
        }
    }
    Ok(())
}

/// Search the exposure (or brightness) of a panel flat, train it and take the frames.
pub(super) async fn acquire_panel(
    shot: &Shot<'_>,
    panel: &FlatDeviceHandle,
    request: &FlatEntryRequest,
) -> Result<Calibration, FlatError> {
    let token = shot.token();
    let auto_brightness = request.mode == FlatMode::AutoBrightness;
    let state = panel.state();
    let panel_high = state.capabilities.and_then(|caps| caps.max_brightness);
    let current = state.status.and_then(|status| status.brightness);
    let initial = request
        .brightness
        .or(current)
        .or(panel_high.map(|max| max / 2));
    let mut exposure = shot.plan.capture.exposure.as_secs_f64();
    let (mut lower, mut upper, mut value) = if auto_brightness {
        let max = panel_high.ok_or("auto brightness requires a dimmable flat illuminator")?;
        let lo = request.min_brightness.unwrap_or(0).min(max);
        let hi = request.max_brightness.unwrap_or(max).min(max);
        if lo > hi {
            return Err("flat brightness bounds do not overlap this device's capabilities".into());
        }
        let start = initial.unwrap_or(lo.midpoint(hi)).clamp(lo, hi);
        (f64::from(lo), f64::from(hi), f64::from(start))
    } else {
        if let Some(brightness) = request.brightness {
            panel
                .set_brightness(brightness)
                .await
                .map_err(|error| error.to_string())?;
            wait_ready(panel, token).await?;
        }
        (shot.plan.exposure_low, shot.plan.exposure_high, exposure)
    };
    let mut brightness = panel_high.and(initial);
    let mut found = false;
    let mut clipped = None;
    for _ in 0..ATTEMPTS {
        if auto_brightness {
            brightness = Some(brightness_value(value));
            panel
                .set_brightness(brightness_value(value))
                .await
                .map_err(|error| error.to_string())?;
            wait_ready(panel, token).await?;
        } else {
            exposure = value;
        }
        let reading = shot.measure(exposure, brightness, false).await?;
        if reading.id.is_some() {
            found = true;
            break;
        }
        clipped = reading.clipped.or(clipped);
        let adjust = if auto_brightness { 1.0 } else { 0.0 };
        if reading.level < shot.target && reading.clipped.is_none() {
            lower = value + adjust;
        } else {
            upper = value - adjust;
        }
        if lower > upper || (upper - lower).abs() < f64::EPSILON {
            break;
        }
        value = lower.midpoint(upper);
        if auto_brightness {
            value = value.floor();
        }
    }
    if !found {
        if let Some(channel) = clipped {
            return Err(channel.error());
        }
        return Err(
            "flat illumination never reached the requested range at the available settings".into(),
        );
    }
    let calibration = Calibration {
        exposure_s: exposure,
        brightness,
    };
    super::training::save(
        shot.core.paths().data.join(super::training::DIR),
        shot.plan.key.clone(),
        calibration,
    )
    .await?;
    shot.report
        .phase(ferrosky_proto::FlatRunPhase::Acquiring, Some(shot.index));
    for _ in 1..request.count {
        let Reading { level, id, clipped } = shot.measure(exposure, brightness, false).await?;
        if let Some(channel) = clipped {
            return Err(channel.error());
        }
        if id.is_none() {
            return Err(format!(
                "flat level changed to {:.1}% after calibration",
                level * 100.0
            )
            .into());
        }
    }
    Ok(calibration)
}

fn brightness_value(value: f64) -> u32 {
    // The discrete search starts from driver-provided u32 bounds and stays within them.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let brightness = value as u32;
    brightness
}

/// Take sky flats, following the changing sky with the exposure of every next frame.
pub(super) async fn acquire_sky(
    shot: &Shot<'_>,
    request: &FlatEntryRequest,
    dither: bool,
) -> Result<Calibration, FlatError> {
    let moves = if dither {
        SkyDither::new(shot.core, shot.token()).await
    } else {
        None
    };
    let result = sky_frames(shot, request, moves.as_ref()).await;
    if let Some(moves) = moves {
        moves.close().await;
    }
    result
}

async fn sky_frames(
    shot: &Shot<'_>,
    request: &FlatEntryRequest,
    mut dither: Option<&SkyDither>,
) -> Result<Calibration, FlatError> {
    let mut exposure = shot.plan.capture.exposure.as_secs_f64();
    let mut last = exposure;
    // Exposure the previous kept frame needed for the target. Twilight changes the sky
    // exponentially, so the change between kept frames predicts the next one.
    let mut needed_before: Option<f64> = None;
    for frame in 0..request.count {
        if frame > 0
            && let Some(moves) = dither
            && let Err(error) = moves.next(shot.core, shot.token()).await
            && !shot.token().is_cancelled()
        {
            // Flats without dithering are better than none before the sky is too dark.
            tracing::warn!(%error, "the sky flats go on without dithering");
            shot.report.warn(format!("dithering stopped: {error}"));
            dither = None;
        }
        let mut found = false;
        for _ in 0..ATTEMPTS {
            let reading = shot.measure(exposure, None, false).await?;
            let (level, id) = (reading.level, reading.id);
            let mut needed = exposure * (shot.target / level.max(0.01)).clamp(0.25, 4.0);
            if let Some(channel) = reading.clipped {
                if level <= shot.target * (1.0 - shot.tolerance) {
                    return Err(channel.error());
                }
                needed = needed.min(exposure * 0.95);
            }
            let trend = if id.is_some() {
                needed_before.map_or(1.0, |before| (needed / before).clamp(0.8, 1.25))
            } else {
                1.0
            };
            let next = (needed * trend).clamp(shot.plan.exposure_low, shot.plan.exposure_high);
            if id.is_some() {
                needed_before = Some(needed);
                last = exposure;
                exposure = next;
                found = true;
                break;
            }
            if (next - exposure).abs() <= f64::EPSILON {
                break;
            }
            exposure = next;
        }
        if !found {
            return Err(
                "sky illumination did not reach the requested range within the exposure bounds"
                    .into(),
            );
        }
        shot.report
            .phase(ferrosky_proto::FlatRunPhase::Acquiring, Some(shot.index));
    }
    Ok(Calibration {
        exposure_s: last,
        brightness: None,
    })
}

/// Switch the illuminator and wait until it reports the requested state.
pub(super) async fn set_light(
    panel: &FlatDeviceHandle,
    on: bool,
    cancel: &CancellationToken,
) -> Result<(), FlatError> {
    panel
        .set_light(on)
        .await
        .map_err(|error| error.to_string())?;
    let expected = if on {
        CalibratorState::Ready
    } else {
        CalibratorState::Off
    };
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match panel.state().status.and_then(|status| status.calibrator) {
                Some(state) if state == expected => return Ok(()),
                Some(CalibratorState::Error) => {
                    return Err("flat illuminator reports an error".into());
                }
                _ => {}
            }
            tokio::select! {
                () = cancel.cancelled() => return Err("flat acquisition cancelled".into()),
                () = tokio::time::sleep(POLL) => {}
            }
        }
    })
    .await
    .map_err(|_| "flat illuminator did not stabilize".to_owned())?
}

/// Wait until a dimmed illuminator is ready again.
pub(super) async fn wait_ready(
    panel: &FlatDeviceHandle,
    cancel: &CancellationToken,
) -> Result<(), FlatError> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match panel.state().status.and_then(|state| state.calibrator) {
                Some(CalibratorState::Ready) => return Ok(()),
                Some(CalibratorState::Error | CalibratorState::Off) => {
                    return Err("flat panel stopped illuminating".into());
                }
                _ => {}
            }
            tokio::select! {
                () = cancel.cancelled() => return Err("flat acquisition cancelled".into()),
                () = tokio::time::sleep(POLL) => {}
            }
        }
    })
    .await
    .map_err(|_| "flat illuminator did not stabilize".to_owned())?
}

/// Run a capture and, when the mode needs safe conditions, abort it as soon as they end.
async fn guard_capture<T>(
    core: &CoreHandle,
    needs_safe: bool,
    token: &CancellationToken,
    capture: impl Future<Output = Result<T, ferrosky_imaging::ImagingError>>,
) -> Result<T, FlatError> {
    if !needs_safe {
        return capture.await.map_err(|error| error.to_string().into());
    }
    require_safe(core)?;
    tokio::pin!(capture);
    let unsafe_condition = async {
        loop {
            if let Err(error) = require_safe(core) {
                break error;
            }
            tokio::time::sleep(POLL).await;
        }
    };
    tokio::select! {
        result = &mut capture => result.map_err(|error| error.to_string().into()),
        error = unsafe_condition => {
            token.cancel();
            let _ = capture.await;
            Err(error)
        }
    }
}

/// Fail unless a connected safety monitor reports safe, or none is configured.
///
/// # Errors
/// The monitor reports unsafe, has no reading, or is configured but disconnected.
pub fn require_safe(core: &CoreHandle) -> Result<(), FlatError> {
    let monitor = core
        .equipment()
        .safety_monitor()
        .filter(|handle| handle.is_connected());
    if let Some(monitor) = monitor {
        match monitor.state().status.and_then(|status| status.safe) {
            Some(true) => {}
            Some(false) => {
                return Err(FlatError::from(
                    "safety monitor reports unsafe flat acquisition conditions",
                )
                .with_reason("flat-safety-unsafe"));
            }
            None => {
                return Err(FlatError::from(
                    "safety monitor has no current flat acquisition status",
                )
                .with_reason("flat-safety-no-status"));
            }
        }
    } else if core
        .profiles()
        .active()
        .settings
        .devices
        .safety_monitor
        .device_id
        .is_some()
    {
        return Err(FlatError::from("configured safety monitor is disconnected")
            .with_reason("flat-safety-disconnected"));
    }
    Ok(())
}
