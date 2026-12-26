// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Dual-rig coordination (M11): group configuration, the sans-IO engine and the per-instance
//! participant. The peer link follows in a later wave.

#![cfg_attr(
    test,
    allow(
        clippy::assert_is_empty,
        clippy::many_single_char_names,
        reason = "terse assertions and short names keep the table-like tests readable"
    )
)]

pub mod config;
pub mod engine;
pub mod flags;
pub mod link;
pub mod participant;
