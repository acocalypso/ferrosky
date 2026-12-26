// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2020 Bruce Waddington
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/MultiStar/MultiStarTracker.cs (PHD2 src/guider_multistar.cpp a6c02722)

//! Host-agnostic port of PHD2's multi-star tracking (`GuiderMultiStar`): tracks the primary star
//! with `Star::find` at its previous position, applies the mass-change check and the optional jump
//! filter, and refines the offset with SNR-weighted secondary star displacements (5-frame
//! stabilisation, 5 sigma enter / 2 sigma exit, per-star 2.5 sigma rejection, hot-pixel eviction,
//! reference re-snap after lock moves). Extension: primary-dropout fallback that estimates the
//! primary position from agreeing secondaries. Not thread-safe; call from the guider loop only.

#![allow(
    clippy::float_cmp,
    reason = "1:1 port: the C# source compares displacements and positions with exact equality"
)]
#![allow(
    clippy::cast_possible_wrap,
    clippy::manual_midpoint,
    reason = "list sizes are tiny; the median keeps the C# expression 0.5 * (a + b) for exact parity"
)]

use super::distance_checker::{DistanceAverager, DistanceChecker};
use super::running_stats::RunningStats;
use super::types::{
    AutoSelectResult, BoundingBoxState, MultiStarFrameResult, MultiStarOptions,
    SecondaryRefreshResult, StarSelectionError, StarSelectionResult, StarSnapshot, TrackedStarInfo,
    TrackedStarStatus, TrackerOutcome, TrackerState,
};
use crate::core::clock::Time;
use crate::core::guide_frame::GuideFrame;
use crate::core::guide_point::GuidePoint;
use crate::core::int_rect::IntRect;
use crate::stars::mass_checker::{MassChecker, MassLimits};
use crate::stars::star::{GuideStar, Star, StarFindMode, StarFindResult};
use crate::stars::star_auto_finder::AutoFindDiagnostics;
use crate::stars::star_finder_options::StarFinderOptions;

const MIN_SEARCH_REGION: i32 = 7;
const MAX_SEARCH_REGION: i32 = 50;

/// Camera-to-mount transform (from calibration) used for the RA distance average.
pub type CameraToMount = Box<dyn Fn(GuidePoint) -> GuidePoint + Send + Sync>;

/// Guide star with tracker bookkeeping (C# private class `TrackedStar`).
#[derive(Debug, Clone)]
struct TrackedStar {
    gs: GuideStar,
    /// Primary position when the reference point was set (dropout fallback).
    primary_at_reference: GuidePoint,
    frame_status: TrackedStarStatus,
    frame_weight: f64,
    displacement: GuidePoint,
}

impl TrackedStar {
    fn new(gs: &GuideStar, primary_at_reference: GuidePoint) -> Self {
        Self {
            gs: gs.clone(),
            primary_at_reference,
            frame_status: TrackedStarStatus::NotMeasured,
            frame_weight: 0.0,
            displacement: GuidePoint::INVALID,
        }
    }

    fn reset_frame_status(&mut self) {
        self.frame_status = TrackedStarStatus::NotMeasured;
        self.frame_weight = 0.0;
        self.displacement = GuidePoint::INVALID;
    }

    fn to_info(&self, index: i32) -> TrackedStarInfo {
        TrackedStarInfo {
            index,
            star: StarSnapshot::of(&self.gs.star),
            reference_point: self.gs.reference_point,
            status: self.frame_status,
            weight: self.frame_weight,
            displacement: self.displacement,
            miss_count: self.gs.miss_count,
            zero_count: self.gs.zero_count,
        }
    }
}

/// Multi-star tracker (PHD2 `GuiderMultiStar`), see the module documentation.
pub struct MultiStarTracker {
    primary: Star,
    guide_stars: Vec<TrackedStar>,
    evicted: Vec<TrackedStarInfo>,
    primary_dist_stats: RunningStats,
    mass_checker: MassChecker,
    distance_checker: DistanceChecker,
    options: MultiStarOptions,
    stabilizing: bool,
    lock_position_moved: bool,
    stars_used: i32,

    // why this frame's secondaries that weren't measured weren't (their published status instead
    // of NotMeasured)
    unmeasured: TrackedStarStatus,

    last_lock: GuidePoint,
    was_paused: bool,
    frame_width: i32,
    frame_height: i32,

    /// Star detection options (search region, HFD limits, saturation, find mode...).
    pub finder_options: StarFinderOptions,
    /// Optional camera-to-mount transform (from calibration) used for the RA distance average.
    pub camera_to_mount: Option<CameraToMount>,
    /// Distance averages (PHD2 `CurrentError` / `CurrentErrorSmoothed`); usable for settling.
    pub distances: DistanceAverager,
}

impl Default for MultiStarTracker {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl MultiStarTracker {
    /// A tracker with the given (or default) options.
    #[must_use]
    pub fn new(
        finder_options: Option<StarFinderOptions>,
        options: Option<MultiStarOptions>,
    ) -> Self {
        let mut primary = Star::new();
        primary.position = GuidePoint::with_validity(0.0, 0.0, false);
        Self {
            primary,
            guide_stars: Vec::new(),
            evicted: Vec::new(),
            primary_dist_stats: RunningStats::new(),
            mass_checker: MassChecker::new(),
            distance_checker: DistanceChecker::new(),
            options: options.unwrap_or_default(),
            stabilizing: false,
            lock_position_moved: false,
            stars_used: 0,
            unmeasured: TrackedStarStatus::NotMeasured,
            last_lock: GuidePoint::INVALID,
            was_paused: false,
            frame_width: 0,
            frame_height: 0,
            finder_options: finder_options.unwrap_or_default(),
            camera_to_mount: None,
            distances: DistanceAverager::new(),
        }
    }

    /// The multi-star options.
    #[must_use]
    pub fn options(&self) -> &MultiStarOptions {
        &self.options
    }

    /// Sets the multi-star options. Enabling multi-star mode clears the primary distance
    /// statistics; disabling it ends stabilisation (PHD2 `SetMultiStarMode`).
    pub fn set_options(&mut self, value: MultiStarOptions) {
        if value.multi_star_enabled && !self.options.multi_star_enabled {
            self.primary_dist_stats.clear();
        }
        if !value.multi_star_enabled {
            self.stabilizing = false;
        }
        self.options = value;
    }

    /// Search region clamped to PHD2's 7..50 px range.
    #[must_use]
    pub fn search_region(&self) -> i32 {
        self.finder_options
            .search_region
            .clamp(MIN_SEARCH_REGION, MAX_SEARCH_REGION)
    }

    /// The primary guide star (PHD2 `m_primaryStar`).
    #[must_use]
    pub fn primary_star(&self) -> &Star {
        &self.primary
    }

    /// Primary (index 0, as selected) followed by the secondary stars.
    #[must_use]
    pub fn guide_stars(&self) -> Vec<&GuideStar> {
        self.guide_stars.iter().map(|t| &t.gs).collect()
    }

    /// Number of guide stars (primary included).
    #[must_use]
    pub fn guide_star_count(&self) -> usize {
        self.guide_stars.len()
    }

    /// The guide star at `index` (0 = primary as selected).
    #[must_use]
    pub fn guide_star(&self, index: usize) -> Option<&GuideStar> {
        self.guide_stars.get(index).map(|t| &t.gs)
    }

    /// True while the primary is found (PHD2 `IsLocked`).
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.primary.was_found()
    }

    /// True while stabilising.
    #[must_use]
    pub fn is_stabilizing(&self) -> bool {
        self.stabilizing
    }

    /// Stars used in the last refined offset (PHD2 `m_starsUsed`).
    #[must_use]
    pub fn stars_used(&self) -> i32 {
        self.stars_used
    }

    // ---------------------------------------------------------------- selection

    /// Runs `AutoFind` and selects the primary and secondary stars (PHD2
    /// `GuiderMultiStar::AutoSelect`). On success the caller should use
    /// [`AutoSelectResult::lock_position`] as lock position. The tracker state is left unchanged
    /// on failure.
    ///
    /// `frame` is the full (preprocessed) frame, `roi` the region of interest (empty for the full
    /// frame), `edge_allowance` an extra edge margin (calibration distance when not calibrated).
    pub fn auto_select(
        &mut self,
        frame: &GuideFrame,
        roi: IntRect,
        edge_allowance: i32,
    ) -> AutoSelectResult {
        let mut diag = AutoFindDiagnostics::default();
        let list_size = if self.options.use_subframes || !self.options.multi_star_enabled {
            1
        } else {
            self.options.max_list_size
        };
        let list = GuideStar::auto_find(
            frame,
            edge_allowance,
            self.search_region(),
            roi,
            list_size,
            &self.finder_options,
            Some(&mut diag),
        );
        // Deviation from PHD2: a failed AutoFind leaves the current guide star list untouched
        // (PHD2's AutoFind may already have cleared m_guideStars).
        if list.is_empty() {
            return AutoSelectResult {
                success: false,
                primary: StarSnapshot::zero(),
                stars: list,
                diagnostics: Some(diag),
            };
        }
        let hint = diag.primary_peak;
        self.initialize_core(frame, &list, hint, Some(diag))
    }

    /// Tracks `primary_star`, one of the stars of a full-frame search (`found`), with the others
    /// as secondaries at their offsets from it. `AutoFind` gives offsets from its own primary,
    /// which need not be the star chosen here (a reacquire takes the one nearest the last
    /// position): the secondaries were then searched in the wrong places and dropped as lost.
    ///
    /// `primary_star` should be an element of `found` (it is excluded from the secondaries by
    /// identity, as in the C# code).
    pub fn initialize_from_search(
        &mut self,
        frame: &GuideFrame,
        primary_star: &GuideStar,
        found: &[GuideStar],
    ) -> AutoSelectResult {
        let mut chosen = primary_star.clone();
        chosen.offset_from_primary = GuidePoint::new(0.0, 0.0);
        let hint = chosen.position;
        let mut result = self.initialize_core(frame, &[chosen], hint, None);
        if !result.success || !self.uses_secondaries(frame) {
            return result;
        }

        let primary_pos = self.primary.position;
        let secondaries = self.secondaries_from(
            found.iter().filter(|s| !std::ptr::eq(*s, primary_star)),
            primary_pos,
        );
        for gs in &secondaries {
            self.guide_stars.push(TrackedStar::new(gs, primary_pos));
        }
        result.stars = self.guide_stars.iter().map(|t| t.gs.clone()).collect();
        result
    }

    /// (Re)initialises from `AutoFind` results computed elsewhere (list primary first). The
    /// primary is re-measured at `primary_hint` (default: the first star's position).
    pub fn initialize(
        &mut self,
        frame: &GuideFrame,
        stars: &[GuideStar],
        primary_hint: Option<GuidePoint>,
    ) -> AutoSelectResult {
        if stars.is_empty() {
            return AutoSelectResult {
                success: false,
                primary: StarSnapshot::zero(),
                stars: Vec::new(),
                diagnostics: None,
            };
        }
        let hint = primary_hint.unwrap_or(stars[0].position);
        self.initialize_core(frame, stars, hint, None)
    }

    fn initialize_core(
        &mut self,
        frame: &GuideFrame,
        list: &[GuideStar],
        hint: GuidePoint,
        diag: Option<AutoFindDiagnostics>,
    ) -> AutoSelectResult {
        self.frame_width = frame.width;
        self.frame_height = frame.height;
        let mut candidate = Star::new();
        let fo = &self.finder_options;
        if !candidate.find(
            frame,
            self.search_region(),
            hint.x as i32,
            hint.y as i32,
            StarFindMode::Centroid,
            fo.min_hfd,
            fo.max_hfd,
            fo.saturation_adu,
        ) {
            return AutoSelectResult {
                success: false,
                primary: StarSnapshot::of(&candidate),
                stars: list.to_vec(),
                diagnostics: diag,
            };
        }

        self.mass_checker.reset();
        copy_star(&candidate, &mut self.primary);
        self.guide_stars.clear();
        for gs in list {
            self.guide_stars
                .push(TrackedStar::new(gs, self.primary.position));
        }
        self.primary_dist_stats.clear();
        self.notify_lock_position_set();
        self.last_lock = self.primary.position;
        AutoSelectResult {
            success: true,
            primary: StarSnapshot::of(&self.primary),
            stars: self.guide_stars.iter().map(|t| t.gs.clone()).collect(),
            diagnostics: diag,
        }
    }

    /// Manually selects the star near `position` (PHD2 `SetCurrentPosition` + `OnLClick`):
    /// single-star usage, secondary stars are cleared. Returns false when no star was found.
    pub fn select_star_at(&mut self, frame: &GuideFrame, position: GuidePoint) -> bool {
        if !position.is_valid
            || position.x <= 0.0
            || position.x >= f64::from(frame.width)
            || position.y <= 0.0
            || position.y >= f64::from(frame.height)
        {
            return false;
        }
        self.frame_width = frame.width;
        self.frame_height = frame.height;
        self.mass_checker.reset();
        let sr = self.search_region();
        let fo = &self.finder_options;
        let found = self.primary.find(
            frame,
            sr,
            position.x as i32,
            position.y as i32,
            fo.find_mode,
            fo.min_hfd,
            fo.max_hfd,
            fo.saturation_adu,
        );
        if !self.primary.is_valid() {
            return false;
        }
        self.clear_secondary_stars();
        if self.guide_stars.is_empty() {
            let gs = GuideStar::from(self.primary.clone());
            self.guide_stars
                .push(TrackedStar::new(&gs, self.primary.position));
        }
        self.notify_lock_position_set();
        self.last_lock = self.primary.position;
        found
    }

    /// Manually selects the star nearest `position` (within the search region) as the primary.
    /// Deviation from PHD2: a click selection there guides on the clicked star alone
    /// ([`select_star_at`](Self::select_star_at)); here, in multi-star mode, the secondary stars
    /// are found with `AutoFind` around it, as after an auto-selection. The tracker state is left
    /// unchanged on failure.
    pub fn select_star(&mut self, frame: &GuideFrame, position: GuidePoint) -> StarSelectionResult {
        if !position.is_valid
            || position.x < 0.0
            || position.x >= f64::from(frame.width)
            || position.y < 0.0
            || position.y >= f64::from(frame.height)
        {
            return StarSelectionResult::failed(StarSelectionError::NoStar, StarSnapshot::zero());
        }
        let mut candidate = Star::new();
        let fo = &self.finder_options;
        if !candidate.find(
            frame,
            self.search_region(),
            position.x as i32,
            position.y as i32,
            StarFindMode::Centroid,
            fo.min_hfd,
            fo.max_hfd,
            fo.saturation_adu,
        ) {
            return StarSelectionResult::failed(
                StarSelectionError::NoStar,
                StarSnapshot::of(&candidate),
            );
        }
        self.frame_width = frame.width;
        self.frame_height = frame.height;
        if !self.is_valid_lock_position(candidate.position) {
            return StarSelectionResult::failed(
                StarSelectionError::NearEdge,
                StarSnapshot::of(&candidate),
            );
        }

        let mut list = vec![GuideStar::from(candidate.clone())];
        list.extend(self.find_secondaries(frame, candidate.position));
        let r = self.initialize_core(frame, &list, candidate.position, None);
        if r.success {
            StarSelectionResult {
                error: StarSelectionError::None,
                primary: r.primary,
                secondary_stars: list.len() as i32 - 1,
            }
        } else {
            StarSelectionResult::failed(StarSelectionError::NoStar, r.primary)
        }
    }

    /// Extension (not in PHD2): replaces the secondary stars with stars found by `AutoFind` around
    /// the current primary, for when the old ones keep being lost (the primary switched to another
    /// star, or the field moved). A lost secondary is otherwise only searched at its original
    /// offset from the primary and never recovers. The list is kept when no star, or fewer than
    /// half as many stars as before, are found (e.g. under clouds). After a replacement the
    /// tracker stabilises and re-snaps the new reference points near the lock position, as after a
    /// lock position change.
    ///
    /// `frame` is the full frame the primary was just measured on. `force` false: first look for
    /// the current secondaries at their offsets from the primary, and keep them when at least
    /// half are there. True: the caller already knows they are lost.
    pub fn refresh_secondary_stars(
        &mut self,
        frame: &GuideFrame,
        force: bool,
    ) -> SecondaryRefreshResult {
        let before = (self.guide_stars.len() as i32 - 1).max(0);
        if !self.primary.was_found() {
            return SecondaryRefreshResult {
                before,
                found: 0,
                replaced: false,
            };
        }
        if !force && before > 0 && self.count_secondaries_at_offsets(frame) * 2 >= before {
            return SecondaryRefreshResult {
                before,
                found: 0,
                replaced: false,
            };
        }
        let found = self.find_secondaries(frame, self.primary.position);
        let n = found.len() as i32;
        if n == 0 || n * 2 < before {
            return SecondaryRefreshResult {
                before,
                found: n,
                replaced: false,
            };
        }

        self.guide_stars.clear();
        let primary_pos = self.primary.position;
        let primary_gs = GuideStar::from(self.primary.clone());
        self.guide_stars
            .push(TrackedStar::new(&primary_gs, primary_pos));
        for gs in &found {
            self.guide_stars.push(TrackedStar::new(gs, primary_pos));
        }
        self.notify_lock_position_set();
        SecondaryRefreshResult {
            before,
            found: n,
            replaced: true,
        }
    }

    /// Number of secondary stars found at their offsets from the current primary (the tracked
    /// stars are not changed).
    fn count_secondaries_at_offsets(&self, frame: &GuideFrame) -> i32 {
        let fo = &self.finder_options;
        let mut probe = Star::new();
        let mut present = 0;
        for t in self.guide_stars.iter().skip(1) {
            let expected = self.primary.position + t.gs.offset_from_primary;
            if self.is_valid_secondary_star_position(expected)
                && probe.find(
                    frame,
                    self.search_region(),
                    expected.x as i32,
                    expected.y as i32,
                    fo.find_mode,
                    fo.min_hfd,
                    fo.max_hfd,
                    fo.saturation_adu,
                )
            {
                present += 1;
            }
        }
        present
    }

    /// `AutoFind`'s stars except the one at (or crowding) `primary_pos`, with offsets from it;
    /// empty in single-star mode.
    fn find_secondaries(&self, frame: &GuideFrame, primary_pos: GuidePoint) -> Vec<GuideStar> {
        if self.uses_secondaries(frame) {
            let found = GuideStar::auto_find(
                frame,
                0,
                self.search_region(),
                IntRect::EMPTY,
                self.options.max_list_size,
                &self.finder_options,
                None,
            );
            self.secondaries_from(found.iter(), primary_pos)
        } else {
            Vec::new()
        }
    }

    fn uses_secondaries(&self, frame: &GuideFrame) -> bool {
        self.options.multi_star_enabled && !self.options.use_subframes && frame.subframe.is_empty()
    }

    /// The stars of a search except the one at (or crowding) `primary_pos`, with offsets from it.
    fn secondaries_from<'a>(
        &self,
        found: impl Iterator<Item = &'a GuideStar>,
        primary_pos: GuidePoint,
    ) -> Vec<GuideStar> {
        let mut list = Vec::new();
        for gs in found {
            if list.len() as i32 >= self.options.max_list_size - 1 {
                break;
            }
            if (gs.position - primary_pos).distance() <= f64::from(self.search_region()) {
                continue;
            }
            let mut c = gs.clone();
            c.offset_from_primary = c.reference_point - primary_pos;
            list.push(c);
        }
        list
    }

    /// Removes all secondary stars (PHD2 `ClearSecondaryStars`).
    pub fn clear_secondary_stars(&mut self) {
        self.guide_stars.truncate(1);
    }

    /// PHD2 `InvalidateCurrentPosition`: the primary becomes invalid; with a full reset no star is
    /// selected any more.
    pub fn invalidate_current_position(&mut self, full_reset: bool) {
        self.primary.invalidate();
        if full_reset {
            self.primary.position = GuidePoint::with_validity(0.0, 0.0, false);
        }
    }

    /// PHD2 `GuiderMultiStar::SetLockPosition` side effects: in multi-star mode, stabilise and
    /// re-snap the secondary references once stable. Called automatically when the lock position
    /// passed to [`process_frame`](Self::process_frame) changes; call explicitly when the guider
    /// re-sets an unchanged lock position.
    pub fn notify_lock_position_set(&mut self) {
        if self.options.multi_star_enabled {
            self.lock_position_moved = true;
            self.stabilizing = true;
        }
    }

    /// Adds a dither to the distance averages (PHD2 `MoveLockPosition`).
    pub fn add_dither_distance(&mut self, camera_distance: f64, ra_distance: f64) {
        self.distances.add_dither(camera_distance, ra_distance);
    }

    // ---------------------------------------------------------------- per frame

    /// Processes one preprocessed frame (PHD2 `UpdateCurrentPosition` + `RefineOffset` + dropout
    /// fallback). `lock_position` is the current lock position (invalid when none); `timestamp`
    /// is the frame time (drives the mass checker window and jump filter; no wall clock).
    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# method")]
    pub fn process_frame(
        &mut self,
        frame: &GuideFrame,
        lock_position: GuidePoint,
        state: TrackerState,
        timestamp: Time,
    ) -> MultiStarFrameResult {
        let now = timestamp.as_millisecond();
        self.frame_width = frame.width;
        self.frame_height = frame.height;
        self.evicted.clear();
        self.unmeasured = TrackedStarStatus::NotMeasured;
        for t in &mut self.guide_stars {
            t.reset_frame_status();
        }

        // Deviation from PHD2: PHD2 resets the distance averages only when leaving a *full* pause;
        // the tracker only knows "paused" and resets on leaving any pause.
        if self.was_paused && !state.is_paused {
            self.distances.need_reset = true;
        }
        self.was_paused = state.is_paused;

        if lock_position.is_valid
            && (!self.last_lock.is_valid
                || lock_position.x != self.last_lock.x
                || lock_position.y != self.last_lock.y)
        {
            self.notify_lock_position_set();
        }
        self.last_lock = lock_position;

        if !self.primary.is_valid() && self.primary.x() == 0.0 && self.primary.y() == 0.0 {
            let mut r = MultiStarFrameResult::new(
                TrackerOutcome::NoStarSelected,
                StarSnapshot::zero(),
                StarFindResult::Error,
                GuidePoint::INVALID,
                self.build_infos(TrackedStarStatus::PrimaryLost),
            );
            r.status = "No star selected".to_string();
            return r;
        }

        let sr = self.search_region();
        let mut new_star = self.primary.clone();
        let (find_mode, min_hfd, max_hfd, sat_adu) = {
            let fo = &self.finder_options;
            (fo.find_mode, fo.min_hfd, fo.max_hfd, fo.saturation_adu)
        };
        let found = new_star.find_at_position(frame, sr, find_mode, min_hfd, max_hfd, sat_adu);
        if !found {
            self.primary.set_error(new_star.last_find_result);
            let measured = StarSnapshot::of(&new_star);
            return self.handle_lost(
                frame,
                lock_position,
                state,
                now,
                new_star.last_find_result,
                measured,
                None,
            );
        }

        if self.options.saturated_primary_is_lost
            && new_star.last_find_result == StarFindResult::Saturated
        {
            // Extension: configured to treat a saturated primary as lost.
            self.primary.set_error(StarFindResult::Saturated);
            let measured = StarSnapshot::of(&new_star);
            return self.handle_lost(
                frame,
                lock_position,
                state,
                now,
                StarFindResult::Saturated,
                measured,
                None,
            );
        }

        // check to see if it seems like the star we just found was the same as the original star
        // by comparing the mass
        let mut mass_limits: Option<MassLimits> = None;
        if self.options.mass_change_threshold_enabled {
            self.mass_checker
                .set_exposure(frame.exposure_ms, self.options.auto_exposure);
            let (reject, limits) = self
                .mass_checker
                .check_mass(new_star.mass, self.options.mass_change_threshold);
            if reject {
                self.primary.set_error(StarFindResult::MassChange);
                self.mass_checker.append_data(new_star.mass, now);
                let mut measured = StarSnapshot::of(&new_star);
                measured.result = StarFindResult::MassChange;
                return self.handle_lost(
                    frame,
                    lock_position,
                    state,
                    now,
                    StarFindResult::MassChange,
                    measured,
                    Some(limits),
                );
            }

            if self.mass_checker.count() >= 5 {
                mass_limits = Some(limits);
            }
        }

        let mut distance;
        let ra_only = state.ra_only;
        if lock_position.is_valid {
            distance = if ra_only {
                (new_star.x() - lock_position.x).abs()
            } else {
                new_star.position.distance_to(lock_position)
            };
        } else {
            distance = 0.0;
        }

        let tolerance = if self.options.tolerate_jumps_enabled {
            self.options.tolerate_jumps_threshold
        } else {
            9e99
        };
        if !self.distance_checker.check_distance(
            distance,
            ra_only,
            tolerance,
            state.is_guiding,
            state.is_paused,
            state.is_settling,
            &self.distances,
            now,
        ) {
            self.primary.set_error(StarFindResult::Error);
            self.unmeasured = TrackedStarStatus::GuideStarLost;
            let mut primary = StarSnapshot::of(&new_star);
            primary.result = StarFindResult::Error;
            let mut r = MultiStarFrameResult::new(
                TrackerOutcome::JumpRejected,
                primary,
                StarFindResult::Error,
                GuidePoint::INVALID,
                self.build_infos(TrackedStarStatus::PrimaryLost),
            );
            r.mass_limits = mass_limits;
            r.status = "Recovering".to_string();
            r.stabilizing = self.stabilizing;
            return r;
        }

        // update the star position, mass, etc.
        copy_star(&new_star, &mut self.primary);
        self.mass_checker.append_data(new_star.mass, now);

        let mut offset = GuidePoint::INVALID;
        let mut primary_only = GuidePoint::INVALID;
        let mut refined = false;
        if lock_position.is_valid {
            offset = self.primary.position - lock_position;
            primary_only = offset;
            // Deviation from PHD2: secondaries are not measured on subframed frames (PHD2 relies
            // on the list having a single star in subframe mode).
            if self.options.multi_star_enabled
                && self.guide_stars.len() > 1
                && frame.subframe.is_empty()
            {
                if self.refine_offset(frame, &mut offset, state) {
                    refined = true;
                    distance = (offset.x * offset.x + offset.y * offset.y).sqrt(); // Distance is reported to clients
                }
            } else {
                self.stars_used = 1;
                self.unmeasured = if self.options.multi_star_enabled {
                    TrackedStarStatus::Subframe
                } else {
                    TrackedStarStatus::MultiStarOff
                };
            }

            let ra = self.ra_distance(offset);
            self.distances.update(distance, ra, state.is_guiding, now);
        } else {
            self.unmeasured = TrackedStarStatus::NotGuiding;
        }

        let status = format!(
            "m={:.0} SNR={:.1}{}",
            self.primary.mass,
            self.primary.snr,
            if self.primary.last_find_result == StarFindResult::Saturated {
                " Saturated"
            } else {
                ""
            }
        );
        let mut r = MultiStarFrameResult::new(
            TrackerOutcome::Found,
            StarSnapshot::of(&self.primary),
            self.primary.last_find_result,
            offset,
            self.build_infos(TrackedStarStatus::Primary),
        );
        r.primary_only_offset = primary_only;
        r.refined = refined;
        r.stars_used = self.stars_used;
        r.stabilizing = self.stabilizing;
        r.distance = distance;
        r.mass_limits = mass_limits;
        r.status = status;
        r
    }

    fn ra_distance(&self, camera_offset: GuidePoint) -> f64 {
        match &self.camera_to_mount {
            Some(f) if camera_offset.is_valid => {
                let m = f(camera_offset);
                if m.is_valid { m.x.abs() } else { 0.0 }
            }
            _ => 0.0,
        }
    }

    /// Use secondary stars to refine the offset (PHD2 `RefineOffset`). Returns true when the
    /// offset was replaced.
    #[allow(
        clippy::too_many_lines,
        clippy::cognitive_complexity,
        reason = "1:1 port of the C# method"
    )]
    fn refine_offset(
        &mut self,
        img: &GuideFrame,
        offset: &mut GuidePoint,
        state: TrackerState,
    ) -> bool {
        let mut primary_sigma = 0.0f64;
        let mut averaged = false;
        let orig_offset = *offset;
        self.stars_used = 1;
        let mut refined = false;
        let sr = self.search_region();
        let (find_mode, min_hfd, max_hfd, sat_adu, max_stars) = {
            let fo = &self.finder_options;
            (
                fo.find_mode,
                fo.min_hfd,
                fo.max_hfd,
                fo.saturation_adu,
                fo.max_stars,
            )
        };

        // Primary star is in position 0 of the list
        self.unmeasured = if !state.is_guiding || !state.guiding_enabled {
            TrackedStarStatus::NotGuiding
        } else if state.is_settling {
            TrackedStarStatus::Settling
        } else {
            TrackedStarStatus::NotMeasured
        };
        if state.is_guiding
            && self.guide_stars.len() > 1
            && state.guiding_enabled
            && !state.is_settling
        {
            let mut sum_weights = 1.0f64;
            let mut sum_x = orig_offset.x;
            let mut sum_y = orig_offset.y;
            let primary_distance = hypot(sum_x, sum_y);

            self.primary_dist_stats.add_value(primary_distance);

            if self.primary_dist_stats.count() > 5 {
                primary_sigma = self.primary_dist_stats.sigma();
                if !self.stabilizing
                    && primary_distance > self.options.stability_sigma_x * primary_sigma
                {
                    self.stabilizing = true; // large primary error, entering stabilization period
                } else if self.stabilizing && primary_distance <= 2.0 * primary_sigma {
                    self.stabilizing = false; // exiting stabilization period
                    if self.lock_position_moved {
                        self.lock_position_moved = false;
                        // updating star positions after lock position change
                        let primary_pos = self.primary.position;
                        for i in 1..self.guide_stars.len() {
                            let t = &mut self.guide_stars[i];
                            let expected_loc = primary_pos + t.gs.offset_from_primary;
                            let found = if is_valid_secondary_star_position_in(
                                expected_loc,
                                self.frame_width,
                                self.frame_height,
                            ) {
                                t.gs.find(
                                    img,
                                    sr,
                                    expected_loc.x as i32,
                                    expected_loc.y as i32,
                                    find_mode,
                                    min_hfd,
                                    max_hfd,
                                    sat_adu,
                                )
                            } else {
                                let (gx, gy) = (t.gs.x() as i32, t.gs.y() as i32);
                                t.gs.find(img, sr, gx, gy, find_mode, min_hfd, max_hfd, sat_adu)
                            };
                            if found {
                                t.gs.reference_point = t.gs.position;
                                t.primary_at_reference = primary_pos;
                                t.gs.was_lost = false;
                                t.frame_status = TrackedStarStatus::Resnapped;
                            } else {
                                // lost star will continue to use the offsetFromPrimary location
                                // for possible recovery
                                t.gs.was_lost = true;
                                t.frame_status = TrackedStarStatus::Lost;
                            }
                        }

                        return false; // All the secondary stars reference points reflect current positions
                    }
                }
            } else {
                self.stabilizing = true; // get some data for primary star movement
            }

            if self.stabilizing {
                self.unmeasured = TrackedStarStatus::Stabilizing;
            }

            if !self.stabilizing && self.guide_stars.len() > 1 && (sum_x != 0.0 || sum_y != 0.0) {
                let primary_pos = self.primary.position;
                let primary_snr = self.primary.snr;
                let mut idx = 1usize;
                while idx < self.guide_stars.len() {
                    if self.stars_used >= max_stars || self.guide_stars.len() == 1 {
                        self.unmeasured = TrackedStarStatus::BeyondMaxStars;
                        break;
                    }
                    let t = &mut self.guide_stars[idx];
                    let found = if t.gs.was_lost {
                        // Look for it based on its original offset from the primary star
                        let expected_loc = primary_pos + t.gs.offset_from_primary;
                        t.gs.find(
                            img,
                            sr,
                            expected_loc.x as i32,
                            expected_loc.y as i32,
                            find_mode,
                            min_hfd,
                            max_hfd,
                            sat_adu,
                        )
                    } else {
                        // Look for it where we last found it
                        let (gx, gy) = (t.gs.x() as i32, t.gs.y() as i32);
                        t.gs.find(img, sr, gx, gy, find_mode, min_hfd, max_hfd, sat_adu)
                    };

                    if found {
                        let d_x = t.gs.x() - t.gs.reference_point.x;
                        let d_y = t.gs.y() - t.gs.reference_point.y;
                        t.displacement = GuidePoint::new(d_x, d_y);

                        t.gs.was_lost = false;
                        self.stars_used += 1;

                        if d_x != 0.0 || d_y != 0.0 {
                            // Handle zero-counting - suspect results of exactly zero movement
                            if d_x == 0.0 || d_y == 0.0 {
                                t.gs.zero_count += 1;
                            } else if t.gs.zero_count > 0 {
                                t.gs.zero_count -= 1;
                            }

                            if t.gs.zero_count == 5 {
                                // Deviation from PHD2: PHD2 leaves its 'erasures' flag set on this
                                // path, which makes it process the following star twice (double
                                // weight). We move on normally.
                                self.evict(idx);
                                continue;
                            }

                            // Handle suspicious excursions - counted as "misses"
                            let secondary_distance = hypot(d_x, d_y);
                            if secondary_distance > 2.5 * primary_sigma {
                                t.gs.miss_count += 1;
                                if t.gs.miss_count > 10 {
                                    // Reset the reference point to wherever it is now
                                    t.gs.reference_point = t.gs.position;
                                    t.primary_at_reference = primary_pos;
                                    t.gs.miss_count = 0;
                                    t.frame_status = TrackedStarStatus::ReferenceReset;
                                } else {
                                    t.frame_status = TrackedStarStatus::Miss;
                                }

                                idx += 1;
                                continue;
                            } else if t.gs.miss_count > 0 {
                                t.gs.miss_count -= 1;
                            }

                            // At this point we have usable data from the secondary star
                            let wt = t.gs.snr / primary_snr;
                            sum_x += wt * d_x;
                            sum_y += wt * d_y;
                            sum_weights += wt;
                            averaged = true;
                            t.frame_status = TrackedStarStatus::Used;
                            t.frame_weight = wt;
                        } else {
                            // exactly zero on both axes, probably a hot pixel, drop it
                            self.evict(idx);
                            continue;
                        }
                    } else {
                        // star not found in its search region
                        t.frame_status = TrackedStarStatus::Lost;
                        t.gs.was_lost = true;
                    }

                    idx += 1;
                }

                if averaged {
                    sum_x /= sum_weights;
                    sum_y /= sum_weights;
                    if hypot(sum_x, sum_y) < primary_distance {
                        // Apply average only if its smaller than single-star delta
                        *offset = GuidePoint::new(sum_x, sum_y);
                        refined = true;
                    }
                }
            }
        }

        refined
    }

    fn evict(&mut self, idx: usize) {
        let mut t = self.guide_stars.remove(idx);
        t.frame_status = TrackedStarStatus::DroppedZero;
        // the index is the position the star had in the list
        self.evicted.push(t.to_info(idx as i32));
    }

    #[allow(clippy::too_many_arguments, reason = "1:1 port of the C# signature")]
    fn handle_lost(
        &mut self,
        frame: &GuideFrame,
        lock_position: GuidePoint,
        state: TrackerState,
        now: i64,
        code: StarFindResult,
        measured: StarSnapshot,
        limits: Option<MassLimits>,
    ) -> MultiStarFrameResult {
        self.unmeasured = TrackedStarStatus::GuideStarLost;
        if self.options.primary_dropout_fallback
            && self.options.multi_star_enabled
            && !self.options.use_subframes
            && frame.subframe.is_empty()
            && lock_position.is_valid
            && state.is_guiding
            && self.guide_stars.len() as i32 > self.options.fallback_min_stars
            && let Some((estimate, used)) = self.try_estimate_primary(frame)
        {
            {
                self.primary.position = estimate; // search hint for the next frame; the error code is kept
                let offset = estimate - lock_position;
                let distance = if state.ra_only {
                    offset.x.abs()
                } else {
                    offset.distance()
                };
                let ra = self.ra_distance(offset);
                self.distances.update(distance, ra, state.is_guiding, now);
                self.stars_used = used;
                let mut r = MultiStarFrameResult::new(
                    TrackerOutcome::Estimated,
                    StarSnapshot {
                        position: estimate,
                        mass: self.primary.mass,
                        snr: self.primary.snr,
                        hfd: self.primary.hfd,
                        peak_value: self.primary.peak_value,
                        result: code,
                    },
                    code,
                    offset,
                    self.build_infos(TrackedStarStatus::PrimaryLost),
                );
                r.stars_used = used;
                r.stabilizing = self.stabilizing;
                r.distance = distance;
                r.mass_limits = limits;
                r.status = format!("{} - position estimated from {used} stars", lost_text(code));
                return r;
            }
        }

        // PHD2 arms the jump filter (forced 2x tolerance for 5 s) whenever the primary is lost.
        // Deviation (extension): not when the fallback provided a position.
        self.distance_checker.activate(now);
        let mut r = MultiStarFrameResult::new(
            TrackerOutcome::Lost,
            measured,
            code,
            GuidePoint::INVALID,
            self.build_infos(TrackedStarStatus::PrimaryLost),
        );
        r.stabilizing = self.stabilizing;
        r.mass_limits = limits;
        r.status = lost_text(code).to_string();
        r
    }

    /// Extension (own code): estimate the primary from secondaries. Each found secondary `i`
    /// gives `estimate_i = primaryAtReference_i + (position_i - reference_i)`; estimates within
    /// `max(2.5 sigma, floor)` of the component-wise median agree. With at least
    /// `fallback_min_stars` agreeing (and at least half of the measured ones) the estimate is the
    /// median of the agreeing ones. Returns the estimate and the number of stars used.
    fn try_estimate_primary(&mut self, frame: &GuideFrame) -> Option<(GuidePoint, i32)> {
        let (find_mode, min_hfd, max_hfd, sat_adu) = {
            let fo = &self.finder_options;
            (fo.find_mode, fo.min_hfd, fo.max_hfd, fo.saturation_adu)
        };
        let sr = self.search_region();
        let primary_pos = self.primary.position;
        let mut candidates: Vec<(usize, GuidePoint)> = Vec::new();
        for i in 1..self.guide_stars.len() {
            let t = &mut self.guide_stars[i];
            let hint = if t.gs.was_lost {
                primary_pos + t.gs.offset_from_primary
            } else {
                t.gs.position
            };
            if !t.gs.find(
                frame,
                sr,
                hint.x as i32,
                hint.y as i32,
                find_mode,
                min_hfd,
                max_hfd,
                sat_adu,
            ) {
                t.gs.was_lost = true;
                t.frame_status = TrackedStarStatus::Lost;
                continue;
            }

            t.gs.was_lost = false;
            let d = t.gs.position - t.gs.reference_point;
            t.displacement = d;
            if d.x == 0.0 && d.y == 0.0 {
                t.frame_status = TrackedStarStatus::FallbackRejected; // hot pixel suspect
                continue;
            }

            candidates.push((i, t.primary_at_reference + d));
        }

        let min_stars = self.options.fallback_min_stars;
        if (candidates.len() as i32) < min_stars {
            for (i, _) in &candidates {
                self.guide_stars[*i].frame_status = TrackedStarStatus::FallbackRejected;
            }
            return None;
        }

        let pts: Vec<GuidePoint> = candidates.iter().map(|c| c.1).collect();
        let med = median_point(&pts);
        let sigma = if self.primary_dist_stats.count() > 5 {
            self.primary_dist_stats.sigma()
        } else {
            0.0
        };
        let gate = (2.5 * sigma).max(self.options.fallback_agreement_floor_px);
        let agree: Vec<(usize, GuidePoint)> = candidates
            .iter()
            .filter(|c| c.1.distance_to(med) <= gate)
            .copied()
            .collect();
        if (agree.len() as i32) < min_stars || agree.len() * 2 < candidates.len() {
            for (i, _) in &candidates {
                self.guide_stars[*i].frame_status = TrackedStarStatus::FallbackRejected;
            }
            return None;
        }

        for c in &candidates {
            self.guide_stars[c.0].frame_status = if agree.iter().any(|a| a.0 == c.0) {
                TrackedStarStatus::FallbackUsed
            } else {
                TrackedStarStatus::FallbackRejected
            };
        }
        let pts: Vec<GuidePoint> = agree.iter().map(|c| c.1).collect();
        Some((median_point(&pts), agree.len() as i32))
    }

    // ---------------------------------------------------------------- geometry helpers

    /// PHD2 `IsValidLockPosition`: the search region around the point must fit in the frame.
    #[must_use]
    pub fn is_valid_lock_position(&self, pt: GuidePoint) -> bool {
        let sr = f64::from(self.search_region());
        pt.x >= 1.0 + sr
            && pt.x + 1.0 + sr < f64::from(self.frame_width)
            && pt.y >= 1.0 + sr
            && pt.y + 1.0 + sr < f64::from(self.frame_height)
    }

    /// PHD2 `IsValidSecondaryStarPosition` (relaxed: 5 px from the edges).
    #[must_use]
    pub fn is_valid_secondary_star_position(&self, pt: GuidePoint) -> bool {
        is_valid_secondary_star_position_in(pt, self.frame_width, self.frame_height)
    }

    /// Subframe to request for the next exposure in subframe mode (PHD2 `GetBoundingBox`); empty
    /// = full frame.
    #[must_use]
    pub fn get_bounding_box(
        &self,
        state: BoundingBoxState,
        lock_position: GuidePoint,
        sensor_width: i32,
        sensor_height: i32,
        force_full_frame: bool,
    ) -> IntRect {
        let subframe;
        let mut pos = GuidePoint::INVALID;
        let sr = self.search_region();
        match state {
            BoundingBoxState::Selected | BoundingBoxState::Calibrating => {
                subframe = self.primary.was_found();
                pos = self.primary.position;
            }
            BoundingBoxState::Guiding => {
                subframe = self.primary.was_found();
                // As long as the star is close to the lock position, keep the subframe at the lock
                // position. Otherwise, follow the star.
                let dist = if lock_position.is_valid {
                    self.primary.position.distance_to(lock_position)
                } else {
                    f64::MAX
                };
                pos = if dist.min(f64::from(i32::MAX)) as i32 > sr / 3 {
                    self.primary.position
                } else {
                    lock_position
                };
            }
            BoundingBoxState::Other => {
                subframe = false;
            }
        }

        if force_full_frame || !subframe {
            return IntRect::EMPTY;
        }
        let bx = IntRect::new(
            (pos.x + 0.5).floor() as i32 - sr,
            (pos.y + 0.5).floor() as i32 - sr,
            2 * sr + 1,
            2 * sr + 1,
        );
        bx.intersect(IntRect::new(0, 0, sensor_width, sensor_height))
    }

    fn build_infos(&self, primary_status: TrackedStarStatus) -> Vec<TrackedStarInfo> {
        let mut list = Vec::with_capacity(self.guide_stars.len() + self.evicted.len() + 1);
        list.push(TrackedStarInfo {
            index: 0,
            star: StarSnapshot::of(&self.primary),
            reference_point: self
                .guide_stars
                .first()
                .map_or(self.primary.position, |t| t.gs.reference_point),
            status: primary_status,
            weight: if primary_status == TrackedStarStatus::Primary {
                1.0
            } else {
                0.0
            },
            displacement: GuidePoint::INVALID,
            miss_count: 0,
            zero_count: 0,
        });
        for (i, t) in self.guide_stars.iter().enumerate().skip(1) {
            let mut info = t.to_info(i as i32);
            if info.status == TrackedStarStatus::NotMeasured {
                info.status = self.unmeasured;
            }
            list.push(info);
        }
        list.extend(self.evicted.iter().cloned());
        list
    }
}

fn is_valid_secondary_star_position_in(pt: GuidePoint, width: i32, height: i32) -> bool {
    pt.x >= 5.0 && pt.x + 5.0 < f64::from(width) && pt.y >= 5.0 && pt.y + 5.0 < f64::from(height)
}

fn hypot(x: f64, y: f64) -> f64 {
    (x * x + y * y).sqrt()
}

fn median_point(pts: &[GuidePoint]) -> GuidePoint {
    let mut xs: Vec<f64> = pts.iter().map(|p| p.x).collect();
    let mut ys: Vec<f64> = pts.iter().map(|p| p.y).collect();
    xs.sort_by(f64::total_cmp);
    ys.sort_by(f64::total_cmp);
    let n = xs.len();
    let mx = if n % 2 == 1 {
        xs[n / 2]
    } else {
        0.5 * (xs[n / 2 - 1] + xs[n / 2])
    };
    let my = if n % 2 == 1 {
        ys[n / 2]
    } else {
        0.5 * (ys[n / 2 - 1] + ys[n / 2])
    };
    GuidePoint::new(mx, my)
}

fn copy_star(from: &Star, to: &mut Star) {
    to.position = from.position;
    to.mass = from.mass;
    to.snr = from.snr;
    to.hfd = from.hfd;
    to.peak_value = from.peak_value;
    to.last_find_result = from.last_find_result;
}

fn lost_text(r: StarFindResult) -> &'static str {
    match r {
        StarFindResult::LowSnr => "Star lost - low SNR",
        StarFindResult::LowMass => "Star lost - low mass",
        StarFindResult::LowHfd => "Star lost - low HFD",
        StarFindResult::TooNearEdge => "Star too near edge",
        StarFindResult::MassChange => "Star lost - mass changed",
        StarFindResult::Saturated => "Star lost - saturated",
        _ => "No star found",
    }
}
