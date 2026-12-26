// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Runs a vendor's device library in a process of its own.
//!
//! A crash or an endless call inside a vendor library then costs its own devices only: the daemon
//! reports them as lost, ends the process and starts a new one at the next connect.
//!
//! - The daemon wraps the vendor's [`DeviceProvider`](ferrosky_equipment::DeviceProvider) in an
//!   [`IsolatedProvider`]. It starts the helper at the first discovery or connect and stops it
//!   when no device was open for a while.
//! - The helper is the same program. It calls [`serve`], which runs the real provider and its
//!   drivers.
//! - Requests and answers are CBOR messages over the helper's standard input and output, frames
//!   go through shared memory. The helper's log arrives over its standard error.
//!
//! Nothing here knows a vendor: the methods of the driver traits travel as
//! [`DriverCall`](ferrosky_equipment::remote::DriverCall)s.

mod drivers;
mod helper;
mod host;
mod link;
mod provider;
mod stdio;
mod wire;

pub use helper::serve;
pub use host::{Isolation, Limits};
pub use provider::{IsolatedProvider, VendorLibrary};
