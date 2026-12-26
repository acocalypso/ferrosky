// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! DSLR and mirrorless cameras through a host-installed `libgphoto2` (Linux and macOS).
//!
//! The library is loaded at run time. Without it, and always on Windows, the provider finds no
//! cameras. RAW files are decoded from memory with `LibRaw` (`ferrosky-raw`).

mod control;
mod driver;
mod io;
mod native;
mod provider;
mod session;
mod settings;
mod specs;
#[cfg(test)]
mod tests;
mod usb;

pub use provider::{BACKEND, GphotoProvider};

/// Whether libgphoto2 is installed, so that cameras can be found.
#[must_use]
pub fn library_installed() -> bool {
    native::installed()
}
