// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! GNSS position and time sources for the Ferrosky daemon.
//!
//! - [`nmea`]: our own NMEA 0183 parser (GGA, RMC, GNS, GSA with checksums) and the
//!   [`nmea::NmeaAccumulator`] that turns sentences into [`Fix`] values.
//! - [`gpsd`]: a gpsd `?WATCH` client (TPV and SKY).
//! - [`serial`]: port and baud discovery plus the listening loop for NMEA receivers.
//! - [`reader`]: [`GnssSource`], [`GnssEvent`] and the supervised [`GnssReader`] thread.
//!
//! The connection flows are ported from NINA's `MyGPS/NMEAGps.cs` and `Gpsd.cs`; the parsers
//! are not (NINA uses `NuGet` packages for them).

pub mod fix;
pub mod gpsd;
pub mod nmea;
pub mod reader;
pub mod serial;

pub use fix::{Fix, FixQuality, NoFix};
pub use nmea::{NmeaAccumulator, NmeaError, Outcome};
pub use reader::{
    GnssError, GnssEvent, GnssReader, GnssSource, ReaderEnv, ReaderOptions, run_once,
};
pub use serial::{BAUD_RATES, SerialOpener, SystemSerial};
