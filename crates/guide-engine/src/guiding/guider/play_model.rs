// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.PlayModel.cs

//! Dec gear play during guiding, with calibration seeding and remeasurement after a slew.

use std::any::Any;

use super::{Guider, GuiderInner, LostStar};
use crate::algorithms::guide_algorithm_base::GuideAlgorithmKind;
use crate::algorithms::i_backlash_compensation::{BacklashCompensation as _, BacklashModel};
use crate::algorithms::play_model_backlash::{PlayModelBacklash, PlayModelState, PlayModelValues};
use crate::calibration::adjuster::CalibrationAdjustment;
use crate::calibration::calibration_data::CalibrationData;
use crate::calibration::dec_play_probe::{DecPlayProbe, DecPlayProbePhase};
use crate::core::clock::Time;
use crate::core::directions::{DecGuideMode, GuideDirection, PierSide};
use crate::core::guide_frame::GuideFrame;
use crate::core::guide_point::GuidePoint;
use crate::core::hardware::MountSnapshot;
use crate::core::pulse_command::PulseCommand;
use crate::guiding::events::{CalibratingEvent, GuiderEvent, StarLostEvent};
use crate::guiding::guide_errors::GuideErrorCode;
use crate::guiding::safety::MountStateWatcher;
use crate::guiding::settings::GuiderSettings;
use crate::guiding::state::GuiderState;
use crate::multi_star::types::{MultiStarFrameResult, TrackerState};

#[derive(Debug)]
pub(super) struct PlayProbe {
    process: DecPlayProbe,
    adjustment: CalibrationAdjustment,
    start: GuidePoint,
    origin: GuidePoint,
    lost: LostStar,
    previous_pier: PierSide,
    inverted_dec: bool,
}

/// One learned play model per guider, swapped into the corrector while selected.
#[derive(Debug, Default)]
pub(crate) struct PlayModelSeam {
    inactive: Option<Box<PlayModelBacklash>>,
    status: Option<PlayModelValues>,
    last_learn_count: i32,
    pub(super) probe: Option<PlayProbe>,
    measured_at: Option<MountSnapshot>,
}

impl Guider {
    /// Latest play model status while it is compensating.
    #[must_use]
    pub fn backlash_play_model_status(&self) -> Option<PlayModelValues> {
        self.read(|g| g.play_model.status.clone())
    }

    /// The learned play model's values, including when fixed compensation is selected.
    #[must_use]
    pub fn backlash_play_model(&self) -> PlayModelValues {
        self.read(|g| {
            g.backlash_play_model().map_or_else(
                || PlayModelBacklash::with_prior(0.0).values(),
                PlayModelBacklash::values,
            )
        })
    }

    /// Restores a play model learned in an earlier session. None leaves this session unchanged.
    pub fn restore_backlash_play_model(&self, state: Option<PlayModelState>) {
        if let Some(state) = state {
            self.post(move |g| {
                g.backlash_play_model_mut().restore(Some(&state));
            });
        }
    }
}

impl GuiderInner {
    fn backlash_play_model(&self) -> Option<&PlayModelBacklash> {
        self.corrector
            .backlash()
            .as_any()
            .downcast_ref()
            .or(self.play_model.inactive.as_deref())
    }

    fn backlash_play_model_mut(&mut self) -> &mut PlayModelBacklash {
        let any: &mut dyn Any = self.corrector.backlash_mut();
        if let Some(play) = any.downcast_mut::<PlayModelBacklash>() {
            return play;
        }
        self.play_model
            .inactive
            .get_or_insert_with(|| Box::new(PlayModelBacklash::with_prior(0.0)))
    }

    /// The play model requires a Dec algorithm that accounts for the motion actually applied.
    pub(super) fn uses_play_model(s: &GuiderSettings) -> bool {
        s.backlash.model == BacklashModel::PlayModel
            && s.dec_algorithm.kind == GuideAlgorithmKind::Predictive
    }

    /// Applies settings while retaining the play model across compensation changes.
    pub(super) fn create_backlash(&mut self, s: &GuiderSettings) {
        let limiter = self.corrector.limiter.clone();
        if Self::uses_play_model(s) {
            if !self.corrector.backlash().as_any().is::<PlayModelBacklash>() {
                let mut play = self
                    .play_model
                    .inactive
                    .take()
                    .unwrap_or_else(|| Box::new(PlayModelBacklash::with_prior(0.0)));
                play.reset_state();
                self.corrector.use_backlash(play);
                self.backlash_step_done(self.now());
            }
            let play = self.backlash_play_model_mut();
            play.set_limiter(Some(limiter));
            play.set_prior_full_reversal(f64::from(s.backlash.pulse_ms));
            play.enable(s.backlash.enabled);
            if !s.backlash.enabled {
                self.play_model.status = None;
            }
        } else {
            self.play_model.status = None;
            if self.fixed_backlash().is_some() {
                self.update_fixed_backlash(&s.backlash);
            } else {
                let fixed = self.create_fixed_backlash(&s.backlash, limiter);
                let previous: Box<dyn Any> = self.corrector.replace_backlash(Box::new(fixed));
                self.play_model.inactive = previous.downcast::<PlayModelBacklash>().ok();
            }
        }
    }

    /// A successful calibration measured the shape of the play on its Dec return.
    pub(super) fn play_model_calibrated(
        &mut self,
        result: &CalibrationData,
        snapshot: &MountSnapshot,
        now: Time,
    ) {
        if result.has_dec_calibration()
            && self
                .backlash_play_model_mut()
                .seed_from_calibration(&result.dec_take_up, result.y_rate)
        {
            self.play_model.measured_at = Some(*snapshot);
            self.play_model.last_learn_count = -1;
            self.emit_play_model_learned(now);
        }
    }

    /// Guiding with a reused calibration begins with a Dec measurement if the mount moved far.
    pub(super) fn start_play_probe(
        &mut self,
        star_position: GuidePoint,
        adj: &CalibrationAdjustment,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> Option<Vec<PulseCommand>> {
        let settings = &self.settings;
        let remeasure = settings.backlash.remeasure_after_slew_deg;
        if !settings.backlash.enabled
            || !Self::uses_play_model(settings)
            || !remeasure.is_finite()
            || remeasure <= 0.0
            || settings.dec_guide_mode != DecGuideMode::Auto
            || self.is_coach_measuring()
            || !adj.calibration.has_dec_calibration()
            || self
                .play_model
                .measured_at
                .as_ref()
                .is_some_and(|measured| {
                    !MountStateWatcher::moved_far_limit(measured, snapshot, remeasure * 60.0)
                })
        {
            return None;
        }

        let process = self.new_play_probe(adj.calibration.y_rate)?;
        let probe = PlayProbe {
            process,
            adjustment: adj.clone(),
            start: star_position,
            origin: star_position,
            lost: LostStar::default(),
            previous_pier: self
                .play_model
                .measured_at
                .map_or(PierSide::Unknown, |measured| measured.pier_side),
            inverted_dec: false,
        };
        self.use_calibration(adj.clone());
        self.set_state(GuiderState::Calibrating);
        Some(self.play_probe_step(probe, star_position, snapshot, now))
    }

    fn new_play_probe(&self, y_rate: f64) -> Option<DecPlayProbe> {
        let max_play = PlayModelBacklash::sizes_ms().last().copied()?;
        DecPlayProbe::new(y_rate, self.settings.max_dec_duration_ms, max_play).ok()
    }

    /// Processes the next camera frame while the Dec play is being measured.
    pub(super) fn play_probe_frame(
        &mut self,
        mut probe: PlayProbe,
        frame: &GuideFrame,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> (MultiStarFrameResult, Vec<PulseCommand>) {
        let result =
            self.tracker
                .process_frame(frame, GuidePoint::INVALID, TrackerState::LOOPING, now);
        if result.star_found() {
            probe.lost = LostStar::default();
            self.last_star_position = result.primary.position;
            let pulses = self.play_probe_step(probe, result.primary.position, snapshot, now);
            return (result, pulses);
        }
        self.emit(GuiderEvent::StarLost(StarLostEvent {
            t: now,
            frame: frame.frame_number,
            time: 0.0,
            star_mass: result.primary.mass,
            snr: result.primary.snr,
            hfd: result.primary.hfd,
            avg_dist: 0.0,
            error_code: result.error_code as i32,
            status: result.status.clone(),
        }));
        if probe.lost.too_long(&self.settings, now) {
            probe.process.abort("star lost");
            let pulses = self.end_play_probe(probe, self.last_star_position, snapshot, now);
            (result, pulses)
        } else {
            self.play_model.probe = Some(probe);
            (result, Vec::new())
        }
    }

    fn play_probe_step(
        &mut self,
        mut probe: PlayProbe,
        star_position: GuidePoint,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> Vec<PulseCommand> {
        let dec_px = self.transform.as_ref().map_or(f64::NAN, |transform| {
            transform.camera_to_mount(star_position - probe.origin).y
        });
        if let Some(pulse) = probe.process.update(dec_px) {
            let process = &probe.process;
            self.emit(GuiderEvent::Calibrating(CalibratingEvent {
                direction: "Backlash".into(),
                distance: dec_px.abs(),
                position: star_position,
                step: (process.north_ms() + process.south_ms()) / process.step_ms(),
                state: process.status(),
                progress: process.progress(),
                ..CalibratingEvent::new(now)
            }));
            self.play_model.probe = Some(probe);
            return vec![pulse];
        }
        if matches!(
            probe.process.phase(),
            DecPlayProbePhase::Measured | DecPlayProbePhase::Failed
        ) {
            return self.end_play_probe(probe, star_position, snapshot, now);
        }
        self.play_model.probe = Some(probe);
        Vec::new()
    }

    fn end_play_probe(
        &mut self,
        probe: PlayProbe,
        star_position: GuidePoint,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> Vec<PulseCommand> {
        self.play_model.measured_at = Some(*snapshot);
        if probe.process.dec_reversed() {
            return self.play_probe_found_dec_reversed(probe, star_position, snapshot, now);
        }

        let measured = probe.process.phase() == DecPlayProbePhase::Measured;
        let seeded = measured
            && self
                .backlash_play_model_mut()
                .seed_from_calibration(probe.process.take_up(), probe.process.rate_px_per_ms());
        let forgotten = !seeded
            && probe.previous_pier != PierSide::Unknown
            && snapshot.pier_side != PierSide::Unknown
            && snapshot.pier_side != probe.previous_pier;
        if forgotten {
            self.backlash_play_model_mut().forget_learned();
        }

        let calibrated_rate = probe.adjustment.calibration.y_rate;
        self.enter_guiding(probe.start, probe.adjustment, now);
        if probe.inverted_dec {
            self.dec_flip.reset();
            self.flip_inverted = true;
        }
        if measured {
            self.backlash_play_model_mut()
                .gear_engaged(GuideDirection::South);
        }

        let mut message = play_probe_message(&probe.process, calibrated_rate, seeded);
        if forgotten {
            message.push_str("; what was learned on the other pier side is forgotten");
        }
        self.emit(GuiderEvent::DecPlayProbe {
            t: now,
            measured: seeded,
            message,
        });
        if seeded || forgotten {
            self.play_model.last_learn_count = -1;
            self.emit_play_model_learned(now);
        }
        Vec::new()
    }

    fn play_probe_found_dec_reversed(
        &mut self,
        mut probe: PlayProbe,
        star_position: GuidePoint,
        snapshot: &MountSnapshot,
        now: Time,
    ) -> Vec<PulseCommand> {
        let prefix = format!(
            "Dec play not measured after the slew: {}",
            probe.process.failure_reason().unwrap_or_default(),
        );
        if probe.adjustment.flipped && self.settings.verify_dec_after_flip && !probe.inverted_dec {
            self.invert_dec_after_flip(now);
            if let Some(adjustment) = self.adjustment.clone()
                && let Some(process) = self.new_play_probe(adjustment.calibration.y_rate)
            {
                self.emit(GuiderEvent::DecPlayProbe {
                    t: now,
                    measured: false,
                    message: format!("{prefix}; Dec inverted for the flipped calibration"),
                });
                self.backlash_play_model_mut()
                    .gear_engaged(GuideDirection::North);
                probe.adjustment = adjustment;
                probe.process = process;
                probe.inverted_dec = true;
                probe.lost = LostStar::default();
                probe.origin = star_position;
                return self.play_probe_step(probe, star_position, snapshot, now);
            }
        }
        self.emit(GuiderEvent::DecPlayProbe {
            t: now,
            measured: false,
            message: format!("{prefix}; calibrating again"),
        });
        self.alert(
            GuideErrorCode::CalibrationInvalidated,
            Some("North pulses moved the star South: the calibration's Dec direction does not fit the mount".to_owned()),
        );
        self.backlash_play_model_mut().reset_state();
        self.corrector.dec_algorithm.reset();
        self.start_calibration(star_position, snapshot, now)
    }

    /// Cancels the ongoing measurement, if any.
    pub(super) fn cancel_play_probe(&mut self) {
        self.play_model.probe = None;
    }

    /// A planned pulse did not go out, so the recorded gear position cannot be used.
    pub(super) fn play_model_pulses_not_sent(&mut self) {
        if let Some(probe) = &mut self.play_model.probe {
            probe.process.abort("a pulse was not sent");
        }
        if self.corrector.backlash().as_any().is::<PlayModelBacklash>() {
            self.corrector.backlash_mut().reset_state();
        }
    }

    /// A calibration's Dec return leaves the South gear face engaged.
    pub(super) fn play_model_after_calibration(&mut self, result: &CalibrationData) {
        if result.has_dec_calibration() && !result.dec_take_up.is_empty() {
            self.backlash_play_model_mut()
                .gear_engaged(GuideDirection::South);
        }
    }

    /// Publishes the current play state and any newly learned model.
    pub(super) fn emit_play_model_learned(&mut self, now: Time) {
        let in_use = Self::uses_play_model(&self.settings);
        let enabled = in_use && self.settings.backlash.enabled;
        let Some(play) = self.backlash_play_model() else {
            self.play_model.status = None;
            return;
        };
        let count = play.learn_count();
        let changed = count != self.play_model.last_learn_count;
        let values = (enabled || changed).then(|| play.values());
        let event = values.as_ref().filter(|_| changed).map(|values| {
            GuiderEvent::BacklashPlayModelLearned {
                t: now,
                state: play.state(now),
                values: values.clone(),
                in_use,
            }
        });
        self.play_model.status = if enabled { values } else { None };
        if let Some(event) = event {
            self.play_model.last_learn_count = count;
            self.emit(event);
        }
    }
}

fn play_probe_message(process: &DecPlayProbe, calibrated_rate: f64, seeded: bool) -> String {
    if process.phase() != DecPlayProbePhase::Measured {
        return format!(
            "Dec play not measured after the slew: {}",
            process.failure_reason().unwrap_or_default()
        );
    }
    let north_ms = process.north_ms();
    let south_ms = process.south_ms();
    let rate = if process.rate_measured() {
        format!(
            ", Dec rate {:.3} px/s (calibrated {:.3} px/s)",
            process.rate_px_per_ms() * 1000.0,
            calibrated_rate * 1000.0
        )
    } else {
        String::new()
    };
    if seeded {
        format!(
            "Dec play measured after the slew: North {north_ms} ms, South {south_ms} ms, gear engaged South{rate}"
        )
    } else {
        format!(
            "Dec play after the slew: gear engaged South (North {north_ms} ms, South {south_ms} ms), the return too short to fit the play{rate}"
        )
    }
}
