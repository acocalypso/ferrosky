// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/DitherPlanner.cs (PHD2 src/myframe.cpp, src/guider.cpp a6c02722)

//! Port of `Guiding/DitherPlanner.cs` (PHD2 `MyFrame::Dither`, `DitherSpiral`,
//! `MoveLockPosition`). T48 ports [`DitherMode`] (a guider setting); T55 adds the planner, which
//! uses `crate::simulation::sim_random::DotnetRandom` for the C# `System.Random`.

use serde::{Deserialize, Serialize};

use crate::core::GuidePoint;
use crate::simulation::DotnetRandom;

/// Dither pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DitherMode {
    /// Random offsets (PHD2 default).
    #[default]
    Random,
    /// Spiral.
    Spiral,
}

/// A planned dither: the mount-axis delta (px) and the resulting camera delta and lock position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DitherPlan {
    /// Mount-axis delta, px.
    pub mount_delta: GuidePoint,
    /// Camera-axis delta, px.
    pub camera_delta: GuidePoint,
    /// The new lock position.
    pub new_lock_position: GuidePoint,
    /// The new lock position is valid.
    pub lock_position_valid: bool,
}

/// Generates dither offsets and computes the new lock position (PHD2 dither semantics).
#[derive(Debug, Clone)]
pub struct DitherPlanner {
    random: DotnetRandom,
    spiral: DitherSpiral,
    /// Dither pattern.
    pub mode: DitherMode,
    /// PHD2 dither scale factor (default 1.0).
    pub scale_factor: f64,
}

impl DitherPlanner {
    /// A planner; `seed` `None` seeds from entropy (C# `new Random()`).
    #[must_use]
    pub fn new(seed: Option<i32>) -> Self {
        Self {
            random: seed.map_or_else(DotnetRandom::from_entropy, DotnetRandom::new),
            spiral: DitherSpiral::new(),
            mode: DitherMode::Random,
            scale_factor: 1.0,
        }
    }

    /// Resets the spiral when guiding starts (PHD2 `MyFrame::StartGuiding`).
    pub fn reset_spiral(&mut self) {
        self.spiral.reset();
    }

    /// Random or spiral mount-axis offset for `amount` pixels.
    pub fn next_mount_offset(&mut self, amount: f64, ra_only: bool) -> GuidePoint {
        let amount = amount * self.scale_factor;
        if self.mode == DitherMode::Spiral {
            let (ra, dec) = self.spiral.next(amount, ra_only);
            return GuidePoint::new(ra, dec);
        }

        let d_ra = amount * (self.random.next_double() * 2.0 - 1.0);
        let d_dec = if ra_only {
            0.0
        } else {
            amount * (self.random.next_double() * 2.0 - 1.0)
        };
        GuidePoint::new(d_ra, d_dec)
    }

    /// Applies a mount-axis delta to the lock position, reflecting it along the RA/Dec axes when
    /// the result would be invalid (too close to the edge), as PHD2 `MoveLockPosition` does.
    /// `mount_to_camera` is the mount to camera transform from the calibration;
    /// `is_valid_lock_position` the lock position validity (edge distance vs search region).
    pub fn plan(
        lock_position: GuidePoint,
        mount_delta: GuidePoint,
        frame_width: i32,
        frame_height: i32,
        mount_to_camera: impl Fn(GuidePoint) -> GuidePoint,
        is_valid_lock_position: impl Fn(GuidePoint) -> bool,
    ) -> DitherPlan {
        let mut best_camera = GuidePoint::INVALID;
        let mut best_mount = GuidePoint::INVALID;
        let mut dbest = f64::NEG_INFINITY;

        for q in 0..4 {
            let sx = 1 - ((q & 1) << 1);
            let sy = 1 - (q & 2);

            let tmp_mount =
                GuidePoint::new(mount_delta.x * f64::from(sx), mount_delta.y * f64::from(sy));
            let tmp_camera = mount_to_camera(tmp_mount);
            let tmp_lock = lock_position + tmp_camera;

            if is_valid_lock_position(tmp_lock) {
                return DitherPlan {
                    mount_delta: tmp_mount,
                    camera_delta: tmp_camera,
                    new_lock_position: tmp_lock,
                    lock_position_valid: true,
                };
            }

            let d = edge_distance(tmp_lock, frame_width, frame_height);
            if q == 0 || d > dbest {
                best_camera = tmp_camera;
                best_mount = tmp_mount;
                dbest = d;
            }
        }

        let new_lock = lock_position + best_camera;
        DitherPlan {
            mount_delta: best_mount,
            camera_delta: best_camera,
            new_lock_position: new_lock,
            lock_position_valid: is_inside_frame(new_lock, frame_width, frame_height),
        }
    }

    /// PHD2 `GuiderMultiStar::IsValidLockPosition`.
    #[must_use]
    pub fn is_valid_lock_position(
        pt: GuidePoint,
        frame_width: i32,
        frame_height: i32,
        search_region: i32,
    ) -> bool {
        let sr = f64::from(search_region);
        pt.x >= 1.0 + sr
            && pt.x + 1.0 + sr < f64::from(frame_width)
            && pt.y >= 1.0 + sr
            && pt.y + 1.0 + sr < f64::from(frame_height)
    }
}

fn is_inside_frame(p: GuidePoint, w: i32, h: i32) -> bool {
    p.x >= 0.0 && p.x < f64::from(w) && p.y >= 0.0 && p.y < f64::from(h)
}

fn edge_distance(p: GuidePoint, w: i32, h: i32) -> f64 {
    p.x.min((f64::from(w) - p.x).min(p.y.min(f64::from(h) - p.y)))
}

/// Port of PHD2 `DitherSpiral`.
#[derive(Debug, Clone)]
struct DitherSpiral {
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    prev_ra_only: bool,
}

impl DitherSpiral {
    fn new() -> Self {
        let mut s = Self {
            x: 0,
            y: 0,
            dx: 0,
            dy: 0,
            prev_ra_only: false,
        };
        s.reset();
        s
    }

    fn reset(&mut self) {
        self.x = 0;
        self.y = 0;
        self.dx = -1;
        self.dy = 0;
        self.prev_ra_only = false;
    }

    fn next(&mut self, amount: f64, ra_only: bool) -> (f64, f64) {
        if ra_only != self.prev_ra_only {
            self.reset();
            self.prev_ra_only = ra_only;
        }

        if ra_only {
            // x = 0,1,-1,-2,2,3,-3,-4,4,5,...
            self.rot();
            let x0 = self.x;
            if self.dy == 0 {
                self.x = -self.x;
            } else {
                self.x += self.dy;
            }

            return (f64::from(self.x - x0) * amount, 0.0);
        }

        if self.x == self.y
            || (self.x > 0 && self.x == -self.y)
            || (self.x <= 0 && self.y == 1 - self.x)
        {
            self.rot();
        }

        self.x += self.dx;
        self.y += self.dy;
        (f64::from(self.dx) * amount, f64::from(self.dy) * amount)
    }

    fn rot(&mut self) {
        let t = -self.dx;
        self.dx = self.dy;
        self.dy = t;
    }
}

/// Fast recenter after a dither: large direct moves (bypassing the guide algorithms) of
/// 0.7 x search region until less than 0.5 px remains on both axes (PHD2 `m_ditherRecenter*`).
#[derive(Debug, Clone)]
pub struct FastRecenter {
    remaining: GuidePoint,
    step: GuidePoint,
    dir_x: i32,
    dir_y: i32,
}

impl Default for FastRecenter {
    fn default() -> Self {
        Self::new()
    }
}

impl FastRecenter {
    /// An inactive recenter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            remaining: GuidePoint::INVALID,
            step: GuidePoint::new(0.0, 0.0),
            dir_x: 0,
            dir_y: 0,
        }
    }

    /// True while recentering.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.remaining.is_valid
    }

    /// Stops recentering.
    pub fn cancel(&mut self) {
        self.remaining = GuidePoint::INVALID;
    }

    /// Starts recentering after a dither with mount delta `mount_delta` (px).
    pub fn start(&mut self, mount_delta: GuidePoint, max_move_pixels: f64) {
        let dist = mount_delta.distance();
        if dist == 0.0 {
            // zero-length dithers only trigger settling
            self.remaining = GuidePoint::INVALID;
            return;
        }

        self.remaining = GuidePoint::new(mount_delta.x.abs(), mount_delta.y.abs());
        self.dir_x = if mount_delta.x < 0.0 { 1 } else { -1 };
        self.dir_y = if mount_delta.y < 0.0 { 1 } else { -1 };
        let f = max_move_pixels * 0.7 / self.remaining.distance();
        self.step = GuidePoint::new(f * self.remaining.x, f * self.remaining.y);
    }

    /// The next mount-axis offset (px, same sign convention as a guide offset) to correct, and
    /// whether recentering finished with this step (the caller then resets the distance tracker).
    /// `None` when not active (C# throws).
    pub fn next_step(&mut self) -> Option<(GuidePoint, bool)> {
        if !self.remaining.is_valid {
            return None;
        }
        let s = GuidePoint::new(
            self.remaining.x.min(self.step.x),
            self.remaining.y.min(self.step.y),
        );
        self.remaining = GuidePoint::new(self.remaining.x - s.x, self.remaining.y - s.y);
        let mut done = false;
        if self.remaining.x < 0.5 && self.remaining.y < 0.5 {
            self.remaining = GuidePoint::INVALID;
            done = true;
        }

        Some((
            GuidePoint::new(s.x * f64::from(self.dir_x), s.y * f64::from(self.dir_y)),
            done,
        ))
    }
}
