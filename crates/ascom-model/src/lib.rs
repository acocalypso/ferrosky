// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Device types and driver error mappings shared by ASCOM COM and Alpaca.

mod device;
mod error;

pub use device::DeviceType;
pub use error::AscomError;
