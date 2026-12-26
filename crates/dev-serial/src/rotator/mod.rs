// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Serial field rotators.

mod nitecrawler;
mod wanderer;

pub use nitecrawler::NitecrawlerRotator;
pub use wanderer::WandererRotator;
pub(crate) use wanderer::probe as probe_wanderer;

use ferrosky_equipment::RotatorCaps;

/// Both rotators move, sync, halt and reverse.
pub(crate) const CAPS: RotatorCaps = RotatorCaps {
    can_move: true,
    can_move_mechanical: true,
    can_sync: true,
    can_halt: true,
    can_reverse: true,
};

/// `angle` in `[0, 360)`.
pub(crate) fn normalize(angle: f64) -> f64 {
    let angle = angle.rem_euclid(360.0);
    // `rem_euclid` of a tiny negative number rounds up to 360.
    if angle >= 360.0 { 0.0 } else { angle }
}
