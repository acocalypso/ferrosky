// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native `OnStep` driver (`OnStepX` firmware 10 and later) over USB serial and TCP.
//!
//! Ported from PI.N.S. The layers, from the wire up:
//!
//! - `port`: the byte stream, a serial port or a TCP connection;
//! - `transport`: one command and its reply at a time, except stops and guide pulses, which go
//!   out while another command still waits for its reply;
//! - `status` and `device`: the commands and what their replies mean;
//! - `mount`: the [`OnStepMount`] driver behind the mount actor.
//!
//! All blocking I/O runs on two [`ferrosky_equipment::DeviceThread`]s per mount: one for
//! commands with replies, one for stops and pulses.

// The driver trait is async; a method that needs no I/O does not wait.
#![allow(clippy::unused_async_trait_impl)]

mod device;
mod error;
mod format;
mod motion;
mod mount;
mod port;
mod provider;
mod status;
mod transport;

pub use mount::OnStepMount;
pub use port::{Address, DEFAULT_TCP_PORT};
pub use provider::{BACKEND, OnStepProvider, UsbPort, is_candidate};

#[cfg(test)]
mod tests;
