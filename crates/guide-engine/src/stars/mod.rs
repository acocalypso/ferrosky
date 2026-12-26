// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Star detection and measurement (port of `NINA.GuideEngine/Stars`).

pub mod mass_checker;
pub mod star;
pub mod star_auto_finder;
pub mod star_finder;
pub mod star_finder_options;

pub use star::{GuideStar, Star, StarFindMode, StarFindResult};
pub use star_finder_options::StarFinderOptions;
