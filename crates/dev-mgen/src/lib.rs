// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/ARCHITECTURE.md
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/IMGEN.cs

//! Lacerta MGEN standalone autoguiders (MGEN-2 and MGEN-3) behind the
//! [`ferrosky_guiding::Guider`] trait.
//!
//! The MGEN guides on its own; this crate only remote-controls it. MGEN-2 is spoken to over
//! the virtual serial port of its FTDI chip. MGEN-3 is reached through Lacerta's `MG3lib`
//! library, which the user installs and which is loaded at run time.
//!
//! [`MgenGuider`] is the guider; [`MgenRemote`] is the remote display (LEDs, screen,
//! buttons); [`mgen2_ports`] lists the ports an MGEN-2 may be on.

mod device;
mod guider;
mod link;
mod mg3lib;
mod mgen2;
mod mgen3;
mod protocol;
mod remote;

#[cfg(test)]
mod tests;

pub use device::{Button, DisplayImage, Led, LedColor, LedState, Model};
pub use guider::{MgenConfig, MgenGuider, Moved};
pub use link::{Mgen2Port, mgen2_ports};
pub use remote::MgenRemote;
