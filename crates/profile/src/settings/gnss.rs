// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! GNSS receiver selection (M14): where the daemon reads its position and satellite time from.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, push};

/// Baud rates accepted for an NMEA serial receiver.
pub const GNSS_BAUD_RATES: [u32; 8] = [2400, 4800, 9600, 19_200, 38_400, 57_600, 115_200, 230_400];

/// Which kind of receiver feeds the daemon.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum GnssSourceKind {
    /// No receiver; the GNSS service is not running.
    #[default]
    None,
    /// An NMEA 0183 receiver on a serial port.
    NmeaSerial,
    /// A gpsd daemon over TCP.
    Gpsd,
}

/// GNSS settings of a profile. With `source: none` (the default) nothing runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct GnssSettings {
    /// Receiver kind.
    pub source: GnssSourceKind,
    /// Serial port of an NMEA receiver; empty searches every port.
    pub serial_port: String,
    /// Baud rate of an NMEA receiver; `0` tries the usual rates.
    pub baud: u32,
    /// gpsd host.
    pub gpsd_host: String,
    /// gpsd TCP port.
    #[schema(maximum = 65535)]
    pub gpsd_port: u16,
}

impl Default for GnssSettings {
    fn default() -> Self {
        Self {
            source: GnssSourceKind::None,
            serial_port: String::new(),
            baud: 0,
            gpsd_host: "localhost".into(),
            gpsd_port: 2947,
        }
    }
}

impl GnssSettings {
    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        match self.source {
            GnssSourceKind::None => {}
            GnssSourceKind::NmeaSerial => {
                if self.baud != 0 && !GNSS_BAUD_RATES.contains(&self.baud) {
                    push(
                        out,
                        &format!("{p}/baud"),
                        format!("must be 0 (automatic) or one of {GNSS_BAUD_RATES:?}"),
                    );
                }
                if self.serial_port.len() > 256 || self.serial_port.chars().any(char::is_control) {
                    push(out, &format!("{p}/serialPort"), "is not a port name".into());
                }
            }
            GnssSourceKind::Gpsd => {
                if self.gpsd_host.trim().is_empty() || self.gpsd_host.len() > 253 {
                    push(
                        out,
                        &format!("{p}/gpsdHost"),
                        "must be a host name or address".into(),
                    );
                }
                if self.gpsd_port == 0 {
                    push(out, &format!("{p}/gpsdPort"), "must be 1 to 65535".into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_and_older_documents_still_load() {
        let settings: GnssSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, GnssSettings::default());
        assert_eq!(settings.source, GnssSourceKind::None);
        let mut out = Vec::new();
        settings.validate("/gnss", &mut out);
        assert_eq!(out.len(), 0);
    }

    #[test]
    fn rejects_bad_values_only_for_the_selected_source() {
        let mut out = Vec::new();
        GnssSettings {
            source: GnssSourceKind::NmeaSerial,
            baud: 1234,
            ..GnssSettings::default()
        }
        .validate("/gnss", &mut out);
        assert_eq!(out[0].pointer, "/gnss/baud");
        out.clear();
        GnssSettings {
            source: GnssSourceKind::Gpsd,
            gpsd_host: " ".into(),
            gpsd_port: 0,
            ..GnssSettings::default()
        }
        .validate("/gnss", &mut out);
        assert_eq!(out.len(), 2);
        out.clear();
        GnssSettings {
            baud: 1234,
            ..GnssSettings::default()
        }
        .validate("/gnss", &mut out);
        assert_eq!(out.len(), 0);
    }
}
