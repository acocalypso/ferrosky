// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Simulator device backend (`sim:*`) and synthetic star field renderer.

// Trait methods are `async fn` in the implementations even where nothing is awaited.
#![allow(
    clippy::unused_async_trait_impl,
    clippy::unused_async,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::struct_excessive_bools,
    clippy::assert_is_empty
)]

mod auxiliary;
pub mod camera;
pub mod config;
pub mod filterwheel;
pub mod focuser;
pub mod mount;
pub mod provider;
pub mod starfield;
pub mod world;

pub use config::SimConfig;
pub use provider::SimProvider;
pub use world::SimWorld;
