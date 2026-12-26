// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/CoachHooks.cs

//! What the guide loop hands a coach step per frame, and the hook a step installs.
//!
//! The C# events `CoachStatusEvent` and `CoachHintEvent` of this file are the
//! [`GuiderEvent::CoachStatus`](crate::guiding::events::GuiderEvent::CoachStatus) and
//! [`GuiderEvent::CoachHint`](crate::guiding::events::GuiderEvent::CoachHint) variants.

use crate::calibration::mount_transform::MountTransform;
use crate::core::clock::Time;
use crate::core::directions::GuideDirection;
use crate::core::guide_point::GuidePoint;
use crate::core::pulse_command::PulseCommand;
use crate::guiding::guide_errors::GuideErrorCode;
use crate::guiding::state::GuiderState;

/// What the guide loop saw in one frame, handed to a coach frame hook (on the loop task). C#
/// `internal`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct CoachFrame {
    /// Frame time.
    pub time: Time,
    /// Frame number.
    pub frame_number: i64,
    /// Guider state.
    pub state: GuiderState,
    /// A mount condition (slewing, homing, tracking off) is active but not (yet) confirmed as an
    /// interruption: measurements skip the frame; trials don't count its time.
    pub mount_busy: bool,
    /// The pulses the hook requested after the previous frame were not sent (the mount became
    /// busy).
    pub pulses_dropped: bool,
    /// Mount-reported right ascension (hours) of the snapshot before the exposure, `None` when
    /// unknown.
    pub right_ascension_hours: Option<f64>,
    /// Primary star measured this frame (not estimated from secondaries).
    pub star_found: bool,
    /// Primary position, camera px.
    pub star_position: GuidePoint,
    /// Offset from the lock position in mount axes, px (RA = X, Dec = Y): the multi-star
    /// combined offset the guider uses.
    pub mount_offset: GuidePoint,
    /// Combined star position (lock + offset) transformed to mount axes, px (absolute; only
    /// differences are meaningful).
    pub mount_position: GuidePoint,
    /// Star SNR.
    pub snr: f64,
    /// Star mass.
    pub mass: f64,
    /// Star HFD, px.
    pub hfd: f64,
    /// Stars used for the offset.
    pub stars_used: i32,
    /// Uncertainty of `mount_offset` from the noise in the frame, σ per axis in px; `None` when
    /// unknown.
    pub measurement_sigma_px: Option<f64>,
    /// Camera ↔ mount transform (C# `required`).
    pub transform: MountTransform,
    /// Frame width, px.
    pub frame_width: i32,
    /// Frame height, px.
    pub frame_height: i32,
    /// Search region half-size, px.
    pub search_region: i32,
    /// Guide pixel scale, arcsec/px.
    pub pixel_scale: f64,
    /// Exposure, ms.
    pub exposure_ms: f64,
    /// Declination, degrees.
    pub declination_deg: Option<f64>,
    /// RA max pulse duration, ms.
    pub max_ra_duration_ms: i32,
    /// Dec max pulse duration, ms.
    pub max_dec_duration_ms: i32,
    // normal guiding (observer hooks)
    /// Settling after a dither.
    pub is_settling: bool,
    /// A recenter move.
    pub is_recenter_move: bool,
    /// RA pulse sent, ms.
    pub ra_duration_ms: i32,
    /// Dec pulse sent, ms.
    pub dec_duration_ms: i32,
    /// Dec pulse direction.
    pub dec_direction: Option<GuideDirection>,
    /// The RA pulse was limited.
    pub ra_limited: bool,
    /// The Dec pulse was limited.
    pub dec_limited: bool,
}

impl CoachFrame {
    /// A frame with the C# defaults (invalid points, zeros) and the required transform.
    #[must_use]
    pub fn new(transform: MountTransform) -> Self {
        Self {
            time: Time::UNIX_EPOCH,
            frame_number: 0,
            state: GuiderState::default(),
            mount_busy: false,
            pulses_dropped: false,
            right_ascension_hours: None,
            star_found: false,
            star_position: GuidePoint::INVALID,
            mount_offset: GuidePoint::INVALID,
            mount_position: GuidePoint::INVALID,
            snr: 0.0,
            mass: 0.0,
            hfd: 0.0,
            stars_used: 0,
            measurement_sigma_px: None,
            transform,
            frame_width: 0,
            frame_height: 0,
            search_region: 0,
            pixel_scale: 0.0,
            exposure_ms: 0.0,
            declination_deg: None,
            max_ra_duration_ms: 0,
            max_dec_duration_ms: 0,
            is_settling: false,
            is_recenter_move: false,
            ra_duration_ms: 0,
            dec_duration_ms: 0,
            dec_direction: None,
            ra_limited: false,
            dec_limited: false,
        }
    }
}

/// Per-frame hook installed by a coach step (C# `ICoachFrameHook`, internal). Called on the
/// guide loop for every guide frame (star found or lost); implementations must be quick and never
/// block.
pub trait CoachFrameHook: Send {
    /// True: measurement mode — guiding output off, multi-star offsets as in guiding, frames
    /// excluded from statistics and safety monitors; pulses returned by
    /// [`on_frame`](Self::on_frame) are issued. False: observe normal guiding (trials).
    fn suspends_guiding(&self) -> bool;

    /// Handles a frame; returns pulses to issue after it (measurement mode only, clamped to the
    /// max durations).
    fn on_frame(&mut self, f: &CoachFrame) -> Vec<PulseCommand>;

    /// Guiding stopped with an error while the hook was installed. Return true when the failure
    /// only ends the hook's measurement (e.g. a runaway during a trial); false interrupts the
    /// session.
    fn on_guiding_failed(&mut self, code: GuideErrorCode) -> bool;
}
