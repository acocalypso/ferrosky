// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! FITS support for unsigned 16-bit images, with optional tile compression.

mod any;
mod compressed;
pub mod header;
pub mod reader;
mod rice;
pub mod writer;

pub use any::read_any_fits_from;
pub use compressed::{FitsCompression, write_compressed_fits};
pub use header::{Card, CardValue, fits_header_cards, fits_header_cards_in_zone};
pub use reader::{read_fits, read_fits_bytes, read_fits_from};
pub use writer::{FitsWriteOptions, write_fits, write_fits_to};

/// FITS logical record size in bytes.
pub const BLOCK: usize = 2880;
/// FITS card size in bytes.
pub const CARD_LEN: usize = 80;
