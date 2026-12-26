// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Logging/GuideLogBridge.cs

//! Port of `Logging/GuideLogBridge.cs`: writes a PHD2-compatible guide log from a guider's event
//! stream.
//!
//! The C# class subscribes to `Guider.EventRaised` and reads the guider's state while handling an
//! event. Here the state comes through [`GuideLogGuider`] (implemented for [`Guider`]), so
//! [`GuideLogBridge::handle_event`] is testable without a running guider, and
//! [`GuideLogBridge::attach`] subscribes it to a real one.
//!
//! Guide logs include selected Predictive notes, pulse response updates, Dec play probe results
//! and Dec direction changes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use super::guide_log_records::{
    GuideLogBacklash, GuideLogCalibrationDirection, GuideLogCalibrationSettings,
    GuideLogCalibrationStep, GuideLogCameraSettings, GuideLogFrameDropped, GuideLogGlobalSettings,
    GuideLogGuiderSettings, GuideLogHeader, GuideLogMountSettings, GuideLogNoiseReduction,
    GuideLogPointing, GuideLogStep,
};
use super::guiding_log::{GuideLogAlgorithm, GuidingLog};
use crate::algorithms::GuideAlgorithmKind;
use crate::algorithms::guide_algorithm_base::GuideAlgorithmBase as _;
use crate::algorithms::i_backlash_compensation::BacklashModel;
use crate::algorithms::i_guide_algorithm::GuideAlgorithm;
use crate::algorithms::play_model_backlash::PlayModelValues;
use crate::algorithms::predictive::{PredictiveNoteKind, as_predictive};
use crate::algorithms::pulse_model::{PulseModelValues, PulseResponseEstimate};
use crate::calibration::calibration_data::CalibrationData;
use crate::core::guide_point::GuidePoint;
use crate::core::hardware::MountState;
use crate::core::sidereal;
use crate::guiding::events::GuiderEvent;
use crate::guiding::guide_errors::{GuideErrorCode, GuideErrorSeverity};
use crate::guiding::guider::Guider;
use crate::guiding::settings::GuiderSettings;
use crate::imaging::frame_preprocessor::NoiseReduction;

/// Guide-log text for the model's current pulse factors and response estimates.
#[must_use]
pub fn pulse_model_text(values: PulseModelValues) -> String {
    fn estimate(value: Option<PulseResponseEstimate>) -> String {
        value.map_or_else(
            || "learning".to_owned(),
            |v| format!("effect {:.2} ± {:.2}", v.effect, v.effect_sigma),
        )
    }
    let windows = values
        .ra
        .map_or(0.0, |v| v.windows)
        .max(values.dec.map_or(0.0, |v| v.windows));
    format!(
        "Pulse model: RA pulses ×{:.2} ({}), Dec pulses ×{:.2} ({}), from {windows:.0} dithers",
        values.ra_effect.recip(),
        estimate(values.ra),
        values.dec_effect.recip(),
        estimate(values.dec),
    )
}

fn play_model_text(values: &PlayModelValues) -> String {
    let position = match values.engaged {
        Some(direction) => format!("engaged {direction:?}"),
        None if values.state_known => "floating".to_owned(),
        None => "position unknown".to_owned(),
    };
    let slack = if values.state_known {
        format!(
            ", play left North {:.0} ms, South {:.0} ms",
            values.slack_north_ms, values.slack_south_ms
        )
    } else {
        String::new()
    };
    format!(
        "Backlash play model: full reversal {:.0} ms ({}), gear {position}{slack}; {} reversals, {} held, from {:.1} take-ups",
        values.full_reversal_ms,
        values.shape,
        values.reversals,
        values.held_moves,
        values.learned_windows,
    )
}

/// Host-provided context for the guide log header.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GuideLogContext {
    /// Equipment profile name.
    pub equipment_profile: String,
    /// Guide camera name.
    pub camera_name: String,
    /// Mount name.
    pub mount_name: String,
    /// Sensor width, px.
    pub sensor_width: i32,
    /// Sensor height, px.
    pub sensor_height: i32,
    /// Pixel size, µm.
    pub pixel_size_um: f64,
    /// Exposure of the dark frame in use (ms); `None` = no dark.
    pub dark_exposure_ms: Option<i32>,
    /// A defect map is in use.
    pub defect_map_in_use: bool,
}

/// What the bridge reads from the guider while handling an event (the C# `Guider` members it
/// uses).
pub trait GuideLogGuider {
    /// The current settings.
    fn settings(&self) -> GuiderSettings;
    /// Image scale, ″/px.
    fn pixel_scale(&self) -> f64;
    /// Search region, px.
    fn search_region(&self) -> i32;
    /// The lock position.
    fn lock_position(&self) -> GuidePoint;
    /// The calibration in use.
    fn calibration(&self) -> Option<CalibrationData>;
    /// Log summaries of the RA and Dec algorithms.
    fn algorithm_summaries(&self) -> (GuideLogAlgorithm, GuideLogAlgorithm);
}

impl GuideLogGuider for Guider {
    fn settings(&self) -> GuiderSettings {
        Guider::settings(self)
    }

    fn pixel_scale(&self) -> f64 {
        Guider::pixel_scale(self)
    }

    fn search_region(&self) -> i32 {
        Guider::search_region(self)
    }

    fn lock_position(&self) -> GuidePoint {
        Guider::lock_position(self)
    }

    fn calibration(&self) -> Option<CalibrationData> {
        Guider::calibration(self)
    }

    fn algorithm_summaries(&self) -> (GuideLogAlgorithm, GuideLogAlgorithm) {
        self.with_algorithms(|ra, dec| (summary(ra), summary(dec)))
    }
}

/// Writes a PHD2-compatible guide log from a guider's event stream. Call
/// [`attach`](Self::attach) once; [`dispose`](Self::dispose) detaches (the [`GuidingLog`] itself
/// is owned by the host).
pub struct GuideLogBridge {
    log: Arc<GuidingLog>,
    mount: Arc<dyn MountState>,
    context: Arc<dyn Fn() -> GuideLogContext + Send + Sync>,
    calibrating: AtomicBool,
    guiding: AtomicBool,
    disposed: AtomicBool,
}

impl GuideLogBridge {
    /// A bridge writing to `log`; `mount` supplies pointing and guide speeds, `context` the
    /// header context.
    #[must_use]
    pub fn new(
        log: Arc<GuidingLog>,
        mount: Arc<dyn MountState>,
        context: Arc<dyn Fn() -> GuideLogContext + Send + Sync>,
    ) -> Self {
        Self {
            log,
            mount,
            context,
            calibrating: AtomicBool::new(false),
            guiding: AtomicBool::new(false),
            disposed: AtomicBool::new(false),
        }
    }

    /// Subscribes the bridge to `guider`'s events (C# constructor `guider.EventRaised += ...`).
    /// The handler holds weak references only. The handler runs on the guider's loop task and
    /// reads the guider's state, so the guider's accessors must be callable from its event
    /// handlers.
    pub fn attach(self: &Arc<Self>, guider: &Arc<Guider>) {
        let bridge: Weak<Self> = Arc::downgrade(self);
        let g: Weak<Guider> = Arc::downgrade(guider);
        guider.on_event(Arc::new(move |e: &GuiderEvent| {
            if let (Some(b), Some(g)) = (bridge.upgrade(), g.upgrade()) {
                b.handle_event(&*g, e);
            }
        }));
    }

    /// Stops writing (C# `Dispose`).
    pub fn dispose(&self) {
        self.disposed.store(true, Ordering::Relaxed);
    }

    /// Handles one guider event (C# `OnEvent`).
    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# switch")]
    pub fn handle_event(&self, guider: &dyn GuideLogGuider, e: &GuiderEvent) {
        if self.disposed.load(Ordering::Relaxed) {
            return;
        }
        let guiding = self.guiding.load(Ordering::Relaxed);
        let calibrating = self.calibrating.load(Ordering::Relaxed);
        let log = &self.log;
        match e {
            GuiderEvent::StartCalibration { .. } => {
                self.calibrating.store(true, Ordering::Relaxed);
                log.start_calibration(&self.build_header(guider));
            }
            GuiderEvent::Calibrating(c) if calibrating => {
                if let Some(dir) = GuideLogCalibrationDirection::parse(&c.direction) {
                    log.calibration_step(&GuideLogCalibrationStep {
                        direction: dir,
                        step: c.step,
                        dx: c.dx,
                        dy: c.dy,
                        x: c.position.x,
                        y: c.position.y,
                        distance: c.distance,
                    });
                }
            }
            GuiderEvent::CalibrationComplete { mount, .. } => {
                self.calibrating.store(false, Ordering::Relaxed);
                log.calibration_complete(mount);
            }
            GuiderEvent::CalibrationFailed { reason, .. } => {
                self.calibrating.store(false, Ordering::Relaxed);
                log.calibration_failed(reason);
            }
            GuiderEvent::StartGuiding { .. } => {
                self.guiding.store(true, Ordering::Relaxed);
                log.guiding_started(&self.build_header(guider));
            }
            GuiderEvent::GuidingStopped { .. } if guiding => {
                self.guiding.store(false, Ordering::Relaxed);
                log.guiding_stopped();
            }
            GuiderEvent::GuideStep(s) if guiding => {
                log.guide_step(&GuideLogStep {
                    frame_number: s.frame,
                    time_sec: s.time,
                    camera_dx: s.dx,
                    camera_dy: s.dy,
                    ra_raw_distance: s.ra_distance_raw,
                    dec_raw_distance: s.dec_distance_raw,
                    ra_guide_distance: s.ra_distance_guide,
                    dec_guide_distance: s.dec_distance_guide,
                    ra_duration_ms: s.ra_duration,
                    ra_direction: s.ra_direction,
                    dec_duration_ms: s.dec_duration,
                    dec_direction: s.dec_direction,
                    star_mass: s.star_mass,
                    snr: s.snr,
                    error_code: s.error_code,
                });
            }
            GuiderEvent::StarLost(l) if guiding || calibrating => {
                log.notify_star_lost(&GuideLogFrameDropped {
                    frame_number: l.frame,
                    time_sec: l.time,
                    star_mass: l.star_mass,
                    snr: l.snr,
                    error_code: l.error_code,
                    status: l.status.clone(),
                });
            }
            GuiderEvent::GuidingDithered { dx, dy, .. } if guiding => {
                log.notify_guiding_dithered(*dx, *dy, guider.lock_position());
            }
            GuiderEvent::SettleBegin { .. } if guiding => {
                log.notify_settling_state_change(GuidingLog::SETTLING_STARTED);
            }
            GuiderEvent::SettleDone { status, .. } if guiding => {
                log.notify_settling_state_change(if *status == 0 {
                    GuidingLog::SETTLING_COMPLETE
                } else {
                    GuidingLog::SETTLING_FAILED
                });
            }
            GuiderEvent::SettingsChanged { .. } if guiding => {
                log.settings_changed(&self.build_header(guider));
            }
            GuiderEvent::LockPositionSet { x, y, .. } if guiding => {
                log.notify_set_lock_position(GuidePoint::new(*x, *y));
            }
            GuiderEvent::PulseModelUpdated { values, .. } if guiding => {
                log.info(&pulse_model_text(*values));
            }
            GuiderEvent::DecPlayProbe { message, .. } if guiding => log.info(message),
            GuiderEvent::BacklashPlayModelLearned { values, in_use: true, .. } if guiding => {
                log.info(&play_model_text(values));
            }
            GuiderEvent::AlgorithmNote { axis, kind, message, .. } if guiding && !matches!(
                kind, PredictiveNoteKind::Summary | PredictiveNoteKind::Restart |
                      PredictiveNoteKind::Fit | PredictiveNoteKind::Noise
            ) => {
                log.info(&format!("Predictive {axis:?}: {message}"));
            }
            GuiderEvent::DecDirectionNote { kind, message, .. } if guiding
                && matches!(kind,
                    crate::algorithms::dec_direction_policy::DecDirectionNoteKind::Switch
                    | crate::algorithms::dec_direction_policy::DecDirectionNoteKind::ValveOpened
                    | crate::algorithms::dec_direction_policy::DecDirectionNoteKind::ValveClosed) =>
            {
                log.info(&format!("Dec guide direction: {message}"));
            }
            GuiderEvent::BacklashPulseLearned { state, .. } if guiding => {
                log.info(&format!(
                    "Dec backlash compensation: pulse {} ms (set {} ms)",
                    state.pulse_ms, state.set_pulse_ms
                ));
            }
            GuiderEvent::Alert(a)
                if guiding && a.code == GuideErrorCode::SecondaryStarsRefreshed =>
            {
                log.info(&format!(
                    "Secondary stars found again: {}",
                    a.detail.as_deref().unwrap_or("")
                ));
            }
            GuiderEvent::Alert(a)
                if (guiding || calibrating) && a.code == GuideErrorCode::SlowGuideFrame =>
            {
                log.info(&format!(
                    "Slow guide frame: {}",
                    a.detail.as_deref().unwrap_or("")
                ));
            }
            GuiderEvent::Alert(a)
                if (guiding || calibrating) && a.severity != GuideErrorSeverity::Info =>
            {
                let detail = a
                    .detail
                    .as_deref()
                    .map_or_else(String::new, |d| format!(" - {d}"));
                log.server_command(&format!(
                    "ALERT {} {:?}: {}{detail}",
                    a.code as i32, a.code, a.message
                ));
            }
            // Other events are not logged (M7 adds the Predictive, pulse model, play model and
            // Dec direction notes).
            _ => {}
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "C# (int) conversions of the exposure and focal length"
    )]
    fn build_header(&self, guider: &dyn GuideLogGuider) -> GuideLogHeader {
        let ctx = (self.context)();
        let s = guider.settings();
        let snap = self.mount.snapshot();
        let speed_ra = snap.guide_rate_ra.map(|r| r * sidereal::ARCSEC_PER_SECOND);
        let speed_dec = snap.guide_rate_dec.map(|r| r * sidereal::ARCSEC_PER_SECOND);
        let (x_alg, y_alg) = guider.algorithm_summaries();
        GuideLogHeader {
            equipment_profile: ctx.equipment_profile,
            global: GuideLogGlobalSettings {
                dither_scale: s.dither_scale,
                pixel_scale: Some(guider.pixel_scale()),
                binning: s.binning,
                focal_length_mm: (s.focal_length_mm > 0.0)
                    .then(|| s.focal_length_mm.round_ties_even() as i32),
                noise_reduction: match s.noise_reduction {
                    NoiseReduction::Mean2x2 => GuideLogNoiseReduction::Mean2x2,
                    NoiseReduction::Median3x3 => GuideLogNoiseReduction::Median3x3,
                    NoiseReduction::None => GuideLogNoiseReduction::None,
                },
                ..GuideLogGlobalSettings::default()
            },
            guider: GuideLogGuiderSettings {
                search_region_px: guider.search_region(),
                mass_change_threshold: s
                    .multi_star
                    .mass_change_threshold_enabled
                    .then_some(s.multi_star.mass_change_threshold),
                multi_star: s.multi_star.multi_star_enabled,
                star_list_size: s.star_finder.max_stars,
            },
            camera: Some(GuideLogCameraSettings {
                name: ctx.camera_name,
                gain: s.gain,
                full_width: ctx.sensor_width,
                full_height: ctx.sensor_height,
                dark_exposure_ms: ctx.dark_exposure_ms,
                defect_map_in_use: ctx.defect_map_in_use,
                pixel_size_um: Some(ctx.pixel_size_um),
            }),
            exposure_ms: s.exposure_ms as i32,
            mount: Some(GuideLogMountSettings {
                name: ctx.mount_name,
                calibration: guider.calibration(),
                x_algorithm: x_alg,
                y_algorithm: y_alg,
                backlash: Some(GuideLogBacklash {
                    enabled: s.backlash.enabled,
                    pulse_ms: s.backlash.pulse_ms,
                    // Guider.UsesPlayModel
                    play_model: s.backlash.model == BacklashModel::PlayModel
                        && s.dec_algorithm.kind == GuideAlgorithmKind::Predictive,
                }),
                pulse_model: Some(s.pulse_model),
                max_ra_duration_ms: s.max_ra_duration_ms,
                max_dec_duration_ms: s.max_dec_duration_ms,
                dec_guide_mode: s.dec_guide_mode,
                ra_guide_speed_arcsec_per_sec: speed_ra,
                dec_guide_speed_arcsec_per_sec: speed_dec,
                ..GuideLogMountSettings::default()
            }),
            calibration_settings: Some(GuideLogCalibrationSettings {
                step_ms: s.calibration.step_ms,
                distance_px: s.calibration.distance_px,
                assume_orthogonal: s.calibration.assume_orthogonal,
            }),
            pointing: GuideLogPointing {
                ra_hours: snap.right_ascension_hours,
                dec_deg: snap.declination_deg,
                pier_side: snap.pier_side,
                rotator_deg: snap.rotator_angle_deg,
                ..GuideLogPointing::default()
            },
            lock_position: guider.lock_position(),
            ..GuideLogHeader::default()
        }
    }
}

/// The guide-log summary of an algorithm (C# `Summary`).
fn summary(a: &dyn GuideAlgorithm) -> GuideLogAlgorithm {
    if let Some(predictive) = as_predictive(a) {
        return GuideLogAlgorithm::new(a.name(), predictive.settings_summary());
    }
    let p = |n: &str, d: f64| a.try_get_param(n).unwrap_or(d);
    match a.kind() {
        GuideAlgorithmKind::Hysteresis => GuideLogAlgorithm::hysteresis(
            p("hysteresis", 0.1),
            p("aggression", 0.7),
            p("minMove", 0.2),
        ),
        GuideAlgorithmKind::ResistSwitch => GuideLogAlgorithm::resist_switch(
            p("minMove", 0.2),
            p("aggression", 1.0),
            p("fastSwitch", 1.0) != 0.0,
        ),
        GuideAlgorithmKind::Lowpass2 => {
            GuideLogAlgorithm::lowpass2(p("aggressiveness", 80.0), p("minMove", 0.2))
        }
        GuideAlgorithmKind::Lowpass => {
            GuideLogAlgorithm::lowpass(p("slopeWeight", 5.0), p("minMove", 0.2))
        }
        _ => GuideLogAlgorithm::none(),
    }
}
