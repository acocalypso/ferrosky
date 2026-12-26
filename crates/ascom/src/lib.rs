// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Windows ASCOM driver discovery and COM automation.

#![cfg(windows)]

mod array;
mod camera;
mod dispatch;
mod driver;
mod focus;
mod host;
mod mount;
mod observatory;
mod provider;
mod registry;
mod remote;
mod rotator;
mod sensors;

pub use array::{Array, ArrayData, ArrayDimension};
pub use dispatch::{ComDevice, ComValue};
pub use host::serve;
pub use provider::AscomProvider;
pub use registry::{RegisteredDriver, registered_drivers};
pub use remote::Helper;
