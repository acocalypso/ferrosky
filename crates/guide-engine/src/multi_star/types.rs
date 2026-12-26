// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/MultiStar/MultiStarTypes.cs

//! Multi-star tracking settings, per-frame results and star selection results.

use serde::{Deserialize, Serialize};

use crate::core::guide_point::GuidePoint;
use crate::stars::mass_checker::{self, MassLimits};
use crate::stars::star::{GuideStar, Star, StarFindResult};
use crate::stars::star_auto_finder::AutoFindDiagnostics;

/// Multi-star tracking settings (PHD2 `GuiderMultiStar` defaults plus the dropout fallback
/// extension).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct MultiStarOptions {
    /// Use secondary stars to refine the offset. Off = single-star guiding.
    pub multi_star_enabled: bool,
    /// Enter stabilisation when the primary distance exceeds this many σ (PHD2
    /// `DEFAULT_STABILITY_SIGMAX`).
    pub stability_sigma_x: f64,
    /// Mass-change check on.
    pub mass_change_threshold_enabled: bool,
    /// Relative mass change threshold (PHD2 `DefaultMassChangeThreshold`).
    pub mass_change_threshold: f64,
    /// "Tolerate jumps" filter (PHD2 `DistanceChecker`), off by default as in PHD2.
    pub tolerate_jumps_enabled: bool,
    /// Jump threshold.
    pub tolerate_jumps_threshold: f64,
    /// Subframe mode: single star only (PHD2 `UseSubframes`).
    pub use_subframes: bool,
    /// Normalise masses by exposure in the mass checker (auto exposure).
    pub auto_exposure: bool,
    /// `AutoFind` list size in multi-star mode (PHD2 `MAX_LIST_SIZE`).
    pub max_list_size: i32,
    /// Extension: when the primary is lost (not found, mass change, or saturated when
    /// `saturated_primary_is_lost`) while guiding, estimate its position from agreeing secondaries
    /// instead of reporting a lost star.
    pub primary_dropout_fallback: bool,
    /// Minimum number of agreeing secondaries for the fallback estimate.
    pub fallback_min_stars: i32,
    /// Agreement gate: secondaries must agree within max(2.5σ, this floor) px of the median
    /// estimate.
    pub fallback_agreement_floor_px: f64,
    /// Treat a saturated primary as lost (PHD2 treats it as found).
    pub saturated_primary_is_lost: bool,
}

impl Default for MultiStarOptions {
    fn default() -> Self {
        Self {
            multi_star_enabled: true,
            stability_sigma_x: 5.0,
            mass_change_threshold_enabled: true,
            mass_change_threshold: mass_checker::DEFAULT_THRESHOLD,
            tolerate_jumps_enabled: false,
            tolerate_jumps_threshold: 4.0,
            use_subframes: false,
            auto_exposure: false,
            max_list_size: 12,
            primary_dropout_fallback: true,
            fallback_min_stars: 3,
            fallback_agreement_floor_px: 0.5,
            saturated_primary_is_lost: false,
        }
    }
}

/// Guider state flags passed per frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct TrackerState {
    /// Guider is in the guiding state (PHD2 `IsGuiding()`).
    pub is_guiding: bool,
    /// A settle is in progress (PHD2 `PhdController::IsSettling()`).
    pub is_settling: bool,
    /// Guiding is paused.
    pub is_paused: bool,
    /// Guiding RA only (distance measured along x only, PHD2 `GuidingRAOnly`).
    pub ra_only: bool,
    /// Mount guiding enabled (PHD2 `pMount->GetGuidingEnabled()`).
    pub guiding_enabled: bool,
}

impl TrackerState {
    /// Looping: not guiding.
    pub const LOOPING: Self = Self::new(false);
    /// Guiding.
    pub const GUIDING: Self = Self::new(true);

    /// C# `new TrackerState(isGuiding)` with the other defaults (guiding enabled).
    #[must_use]
    pub const fn new(is_guiding: bool) -> Self {
        Self {
            is_guiding,
            is_settling: false,
            is_paused: false,
            ra_only: false,
            guiding_enabled: true,
        }
    }
}

/// Overall outcome of one tracked frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TrackerOutcome {
    /// Primary found; offset valid when a lock position is set.
    Found,
    /// Primary lost but its position was estimated from secondaries (extension).
    Estimated,
    /// Primary lost (see [`MultiStarFrameResult::error_code`]).
    Lost,
    /// Frame rejected by the jump filter ("tolerate jumps").
    JumpRejected,
    /// No star selected yet.
    NoStarSelected,
}

/// What happened to a tracked star in the frame (for UI overlays and logs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TrackedStarStatus {
    /// The primary star, measured.
    Primary,
    /// The primary star could not be used this frame.
    PrimaryLost,
    /// Secondary contributed to the weighted offset (PHD2 log flag "U").
    Used,
    /// Secondary excursion above 2.5σ, excluded this frame ("M").
    Miss,
    /// Secondary reference point reset after more than 10 misses ("R").
    ReferenceReset,
    /// Secondary not found in its search box ("L").
    Lost,
    /// Secondary evicted as a probable hot pixel (zero displacement, "DZ").
    DroppedZero,
    /// Secondary not measured this frame, for none of the reasons below (e.g. no primary
    /// selected, or the primary sits exactly on the lock position). The reasons that follow are
    /// its more specific forms; [`TrackedStarStatus::is_unmeasured`] covers them all.
    NotMeasured,
    /// Secondary reference re-snapped after a lock position change.
    Resnapped,
    /// Secondary used for the primary-dropout estimate.
    FallbackUsed,
    /// Secondary measured for the dropout estimate but disagreed with the others.
    FallbackRejected,
    /// Secondary not measured: secondaries count only while guiding (looping, calibrating, no
    /// lock position, or mount guiding disabled).
    NotGuiding,
    /// Secondary not measured: the guider is settling (after the start of guiding or a dither).
    Settling,
    /// Secondary not measured: the tracker is stabilising, during the first frames of guiding or
    /// after the primary moved more than `stability_sigma_x` times its usual scatter (PHD2's
    /// stabilisation period).
    Stabilizing,
    /// Secondary not measured: the frame already had `max_stars` stars (primary included).
    BeyondMaxStars,
    /// Secondary not measured: the primary was lost or its jump rejected, and no dropout estimate
    /// measured it.
    GuideStarLost,
    /// Secondary not measured: subframes hold the primary only.
    Subframe,
    /// Secondary not measured: multi-star guiding is off.
    MultiStarOff,
}

impl TrackedStarStatus {
    /// Every value in declaration order (C# `Enum.GetValues`).
    pub const ALL: [Self; 18] = [
        Self::Primary,
        Self::PrimaryLost,
        Self::Used,
        Self::Miss,
        Self::ReferenceReset,
        Self::Lost,
        Self::DroppedZero,
        Self::NotMeasured,
        Self::Resnapped,
        Self::FallbackUsed,
        Self::FallbackRejected,
        Self::NotGuiding,
        Self::Settling,
        Self::Stabilizing,
        Self::BeyondMaxStars,
        Self::GuideStarLost,
        Self::Subframe,
        Self::MultiStarOff,
    ];

    /// The C# name (`ToString()`), as published in `StarInfo::reject_reason`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Primary => "Primary",
            Self::PrimaryLost => "PrimaryLost",
            Self::Used => "Used",
            Self::Miss => "Miss",
            Self::ReferenceReset => "ReferenceReset",
            Self::Lost => "Lost",
            Self::DroppedZero => "DroppedZero",
            Self::NotMeasured => "NotMeasured",
            Self::Resnapped => "Resnapped",
            Self::FallbackUsed => "FallbackUsed",
            Self::FallbackRejected => "FallbackRejected",
            Self::NotGuiding => "NotGuiding",
            Self::Settling => "Settling",
            Self::Stabilizing => "Stabilizing",
            Self::BeyondMaxStars => "BeyondMaxStars",
            Self::GuideStarLost => "GuideStarLost",
            Self::Subframe => "Subframe",
            Self::MultiStarOff => "MultiStarOff",
        }
    }

    /// Not measured this frame: `NotMeasured` or one of its specific reasons.
    #[must_use]
    pub fn is_unmeasured(self) -> bool {
        matches!(
            self,
            Self::NotMeasured
                | Self::NotGuiding
                | Self::Settling
                | Self::Stabilizing
                | Self::BeyondMaxStars
                | Self::GuideStarLost
                | Self::Subframe
                | Self::MultiStarOff
        )
    }

    /// [`is_unmeasured`](Self::is_unmeasured) for a reject reason as published
    /// (`StarInfo::reject_reason`), including recordings from before the specific reasons, which
    /// say `NotMeasured` for all of them.
    #[must_use]
    pub fn is_unmeasured_reason(reason: Option<&str>) -> bool {
        reason.is_some_and(|r| Self::ALL.iter().any(|s| s.is_unmeasured() && s.name() == r))
    }
}

/// Measurement snapshot of a star.
///
/// `Default` gives `result = Error`; C# `default(StarSnapshot)` has `Ok` (0), see
/// [`StarSnapshot::zero`].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct StarSnapshot {
    /// Position.
    pub position: GuidePoint,
    /// Mass.
    pub mass: f64,
    /// SNR.
    pub snr: f64,
    /// HFD.
    pub hfd: f64,
    /// Peak pixel value.
    pub peak_value: u16,
    /// Find result.
    pub result: StarFindResult,
}

impl StarSnapshot {
    /// Snapshot of a star's current measurement.
    #[must_use]
    pub fn of(s: &Star) -> Self {
        Self {
            position: s.position,
            mass: s.mass,
            snr: s.snr,
            hfd: s.hfd,
            peak_value: s.peak_value,
            result: s.last_find_result,
        }
    }

    /// C# `default(StarSnapshot)`: all zero, invalid position, result `Ok`.
    #[must_use]
    pub fn zero() -> Self {
        Self {
            result: StarFindResult::Ok,
            ..Self::default()
        }
    }
}

/// Per-star information of a tracked frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackedStarInfo {
    /// Index in the guide star list (0 = primary).
    pub index: i32,
    /// Latest measurement.
    pub star: StarSnapshot,
    /// Reference point displacements are measured against.
    pub reference_point: GuidePoint,
    /// What happened this frame.
    pub status: TrackedStarStatus,
    /// Weight in the combined offset (1 for the primary, SNR ratio for used secondaries, else 0).
    pub weight: f64,
    /// Displacement from the reference point (secondaries), invalid when not measured.
    pub displacement: GuidePoint,
    /// Excursion miss counter.
    pub miss_count: i32,
    /// Zero-displacement counter.
    pub zero_count: i32,
}

/// Result of `MultiStarTracker::process_frame`.
#[derive(Debug, Clone, PartialEq)]
pub struct MultiStarFrameResult {
    /// Outcome.
    pub outcome: TrackerOutcome,
    /// Primary star measurement (for `Estimated` the estimated position with the last good
    /// mass/SNR/HFD).
    pub primary: StarSnapshot,
    /// Primary find result: Ok/Saturated when found, otherwise why it was lost.
    pub error_code: StarFindResult,
    /// Offset to guide on, camera px relative to the lock position; invalid when unusable or no
    /// lock position.
    pub camera_offset: GuidePoint,
    /// Offset of the primary alone (before multi-star refinement); C# default invalid.
    pub primary_only_offset: GuidePoint,
    /// True when the SNR-weighted multi-star offset replaced the primary-only offset.
    pub refined: bool,
    /// Stars contributing to the offset (PHD2 `m_starsUsed`).
    pub stars_used: i32,
    /// Multi-star stabilisation active (single-star offsets).
    pub stabilizing: bool,
    /// Distance from the lock position (after refinement), px; RA-only distance when guiding RA
    /// only.
    pub distance: f64,
    /// Mass checker limits when the mass check ran.
    pub mass_limits: Option<MassLimits>,
    /// All guide stars (primary first) with per-star status.
    pub stars: Vec<TrackedStarInfo>,
    /// Human readable status (PHD2 `StarStatusStr` / `StarStatus`).
    pub status: String,
}

impl MultiStarFrameResult {
    /// A result with the required fields and C# defaults for the rest.
    #[must_use]
    pub fn new(
        outcome: TrackerOutcome,
        primary: StarSnapshot,
        error_code: StarFindResult,
        camera_offset: GuidePoint,
        stars: Vec<TrackedStarInfo>,
    ) -> Self {
        Self {
            outcome,
            primary,
            error_code,
            camera_offset,
            primary_only_offset: GuidePoint::INVALID,
            refined: false,
            stars_used: 0,
            stabilizing: false,
            distance: 0.0,
            mass_limits: None,
            stars,
            status: String::new(),
        }
    }

    /// True when the primary position was estimated from secondaries (extension).
    #[must_use]
    pub fn is_estimated(&self) -> bool {
        self.outcome == TrackerOutcome::Estimated
    }

    /// True when an offset can be used for guiding.
    #[must_use]
    pub fn has_offset(&self) -> bool {
        self.camera_offset.is_valid
    }

    /// Found or estimated.
    #[must_use]
    pub fn star_found(&self) -> bool {
        matches!(
            self.outcome,
            TrackerOutcome::Found | TrackerOutcome::Estimated
        )
    }
}

/// Result of `MultiStarTracker::auto_select`.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoSelectResult {
    /// True when a star was selected.
    pub success: bool,
    /// The primary.
    pub primary: StarSnapshot,
    /// All found stars, primary first.
    pub stars: Vec<GuideStar>,
    /// `AutoFind` diagnostics, when collected.
    pub diagnostics: Option<AutoFindDiagnostics>,
}

impl AutoSelectResult {
    /// Suggested lock position (the primary position), invalid on failure.
    #[must_use]
    pub fn lock_position(&self) -> GuidePoint {
        if self.success {
            self.primary.position
        } else {
            GuidePoint::INVALID
        }
    }
}

/// Why a manual star selection failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum StarSelectionError {
    /// Success.
    #[default]
    None,
    /// No star was found around the requested position.
    NoStar,
    /// The star is too close to the frame edge for the search region.
    NearEdge,
    /// The guider is guiding, calibrating, starting to guide or running the Coach.
    Busy,
    /// The guider is not looping exposures.
    NotLooping,
    /// The request was replaced by a newer one, or the loop stopped before a frame arrived.
    Cancelled,
}

/// Result of a manual star selection (`MultiStarTracker::select_star`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StarSelectionResult {
    /// Why the selection failed, `None` on success.
    pub error: StarSelectionError,
    /// The selected star (on failure the last measurement, if any).
    pub primary: StarSnapshot,
    /// Number of secondary stars found around it (multi-star mode).
    pub secondary_stars: i32,
}

impl StarSelectionResult {
    /// True on success.
    #[must_use]
    pub fn success(&self) -> bool {
        self.error == StarSelectionError::None
    }

    /// A failure with the given primary (the C# default is `default(StarSnapshot)`, see
    /// [`StarSnapshot::zero`]).
    #[must_use]
    pub fn failed(error: StarSelectionError, primary: StarSnapshot) -> Self {
        Self {
            error,
            primary,
            secondary_stars: 0,
        }
    }
}

/// Result of `MultiStarTracker::refresh_secondary_stars`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SecondaryRefreshResult {
    /// Secondary stars before the refresh.
    pub before: i32,
    /// Secondary stars found around the primary.
    pub found: i32,
    /// True when the found stars replaced the previous secondaries.
    pub replaced: bool,
}

/// Guider state relevant to the subframe bounding box (PHD2 `GetBoundingBox`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BoundingBoxState {
    /// Any other state.
    #[default]
    Other,
    /// Star selected.
    Selected,
    /// Calibrating.
    Calibrating,
    /// Guiding.
    Guiding,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmeasured_reasons() {
        assert!(TrackedStarStatus::is_unmeasured_reason(Some("NotMeasured")));
        assert!(TrackedStarStatus::is_unmeasured_reason(Some("Settling")));
        assert!(!TrackedStarStatus::is_unmeasured_reason(Some("Used")));
        assert!(!TrackedStarStatus::is_unmeasured_reason(None));
        assert_eq!(
            TrackedStarStatus::ALL
                .iter()
                .filter(|s| s.is_unmeasured())
                .count(),
            8
        );
    }

    #[test]
    fn defaults() {
        let o = MultiStarOptions::default();
        assert!((o.mass_change_threshold - 0.5).abs() < f64::EPSILON);
        assert_eq!(TrackerState::new(false), TrackerState::LOOPING);
        let f = StarSelectionResult::failed(StarSelectionError::NoStar, StarSnapshot::zero());
        assert!(!f.success());
        assert_eq!(f.primary.result, StarFindResult::Ok);
    }
}
