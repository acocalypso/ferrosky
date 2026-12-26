// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The closed-loop simulator, virtual time and the bit-exact random number generators (port of
//! `NINA.GuideEngine/Simulation`).
//!
//! `dotnet_random` is an addition to the C# layout: the seeded .NET `System.Random` that the C#
//! code gets from the runtime (re-exported as `sim_random::DotnetRandom`).

pub mod config;
pub mod dotnet_random;
pub mod scenario;
pub mod sim_random;
pub mod simulated_camera;
pub mod simulated_mount;
pub mod simulated_sky;
pub mod simulator;
pub mod virtual_clock;

pub use dotnet_random::DotnetRandom;
pub use sim_random::SimRng;
pub use virtual_clock::VirtualClock;
