// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyGPS/Gpsd.cs

//! The gpsd client flow of NINA's `Gpsd`: resolve the host, connect (10 s), send
//! `?WATCH={"enable":true,"json":true}` and read the JSON reports. A `TPV` with mode 3 is a
//! fix, mode 2 is reported as a 2D-only receiver (`GnssNoFixException`).
//!
//! Differences from NINA: the connection stays open and keeps delivering fixes, `SKY` reports
//! feed HDOP and the satellite count, the JSON is read with serde instead of a JSON schema, and
//! every resolved address is tried (`localhost` may resolve to `::1` first).

use crate::fix::{Fix, FixQuality, NoFix};
use crate::reader::{GnssError, GnssEvent, Session};
use serde::Deserialize;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Instant;

/// The command that starts the JSON report stream.
pub const WATCH_COMMAND: &str = "?WATCH={\"enable\":true,\"json\":true}\n";

/// Longest accepted report line; anything longer is dropped as garbage.
const MAX_LINE: usize = 64 * 1024;

/// A `TPV` (time-position-velocity) report.
#[derive(Clone, Debug, PartialEq)]
pub struct Tpv {
    /// 0/1 no fix, 2 two-dimensional, 3 three-dimensional.
    pub mode: u8,
    /// Latitude in degrees.
    pub latitude_deg: Option<f64>,
    /// Longitude in degrees.
    pub longitude_deg: Option<f64>,
    /// Height above mean sea level (`altMSL`, else the older `alt`, else `altHAE`).
    pub altitude_m: Option<f64>,
    /// UTC of the report.
    pub time: Option<jiff::Timestamp>,
    /// gpsd `status` (0 unknown, 1 normal, 2 DGPS, 3 RTK fixed, 4 RTK float, 5 and 6 dead
    /// reckoning, 7 surveyed, 8 simulated, 9 P(Y)).
    pub status: Option<u8>,
}

/// A `SKY` (satellite view) report.
#[derive(Clone, Debug, PartialEq)]
pub struct Sky {
    /// Horizontal dilution of precision.
    pub hdop: Option<f64>,
    /// Satellites used in the solution.
    pub satellites_used: Option<u32>,
}

/// A parsed gpsd report.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// Position report.
    Tpv(Tpv),
    /// Satellite view.
    Sky(Sky),
    /// Any other class (`VERSION`, `WATCH`, `DEVICES`, ...).
    Other,
}

#[derive(Deserialize)]
struct Satellite {
    #[serde(default)]
    used: bool,
}

#[derive(Deserialize)]
struct Raw {
    class: String,
    mode: Option<u8>,
    lat: Option<f64>,
    lon: Option<f64>,
    #[serde(rename = "altMSL")]
    alt_msl: Option<f64>,
    alt: Option<f64>,
    #[serde(rename = "altHAE")]
    alt_hae: Option<f64>,
    time: Option<String>,
    status: Option<u8>,
    hdop: Option<f64>,
    #[serde(rename = "uSat")]
    u_sat: Option<u32>,
    satellites: Option<Vec<Satellite>>,
}

/// Parse one gpsd JSON line.
pub fn parse_message(line: &str) -> Result<Message, serde_json::Error> {
    let raw: Raw = serde_json::from_str(line)?;
    Ok(match raw.class.as_str() {
        "TPV" => Message::Tpv(Tpv {
            mode: raw.mode.unwrap_or(0),
            latitude_deg: raw.lat.filter(|v| v.is_finite()),
            longitude_deg: raw.lon.filter(|v| v.is_finite()),
            altitude_m: raw
                .alt_msl
                .or(raw.alt)
                .or(raw.alt_hae)
                .filter(|v| v.is_finite()),
            time: raw.time.as_deref().and_then(|t| t.parse().ok()),
            status: raw.status,
        }),
        "SKY" => Message::Sky(Sky {
            hdop: raw.hdop.filter(|v| v.is_finite()),
            satellites_used: raw.u_sat.or_else(|| {
                raw.satellites.as_ref().map(|list| {
                    u32::try_from(list.iter().filter(|s| s.used).count()).unwrap_or(u32::MAX)
                })
            }),
        }),
        _ => Message::Other,
    })
}

/// Turn a `TPV` into a fix.
pub fn fix_from_tpv(
    tpv: &Tpv,
    sky: Option<&Sky>,
    received_at: jiff::Timestamp,
) -> Result<Fix, NoFix> {
    match tpv.mode {
        3 => {}
        2 => return Err(NoFix::TwoDimensional),
        _ => return Err(NoFix::Invalid),
    }
    let quality = match tpv.status {
        None | Some(0 | 1 | 7) => FixQuality::Gps,
        Some(2) => FixQuality::Dgps,
        Some(3) => FixQuality::RtkFixed,
        Some(4) => FixQuality::RtkFloat,
        Some(5 | 6) => FixQuality::Estimated,
        Some(9) => FixQuality::Pps,
        Some(_) => return Err(NoFix::Untrusted),
    };
    let (Some(latitude_deg), Some(longitude_deg), Some(elevation_m)) =
        (tpv.latitude_deg, tpv.longitude_deg, tpv.altitude_m)
    else {
        return Err(NoFix::Incomplete);
    };
    Ok(Fix {
        latitude_deg,
        longitude_deg,
        elevation_m,
        utc: tpv.time,
        quality,
        satellites: sky.and_then(|s| s.satellites_used),
        hdop: sky.and_then(|s| s.hdop),
        received_at,
    })
}

fn connect(host: &str, port: u16, session: &Session<'_>) -> Result<TcpStream, GnssError> {
    if host.trim().is_empty() {
        return Err(GnssError::InvalidHost("no host specified".into()));
    }
    let addresses: Vec<_> = (host.trim(), port)
        .to_socket_addrs()
        .map_err(|error| GnssError::InvalidHost(format!("{host}: {error}")))?
        .collect();
    if addresses.is_empty() {
        return Err(GnssError::InvalidHost(format!("{host} has no address")));
    }
    let mut last = String::new();
    for address in addresses {
        session.check()?;
        match TcpStream::connect_timeout(&address, session.env.options.connect_timeout) {
            Ok(stream) => return Ok(stream),
            Err(error) => last = format!("{address}: {error}"),
        }
    }
    Err(GnssError::Connect(last))
}

/// Connect to gpsd and deliver fixes until the connection fails, gpsd falls silent or a stop is
/// requested.
pub(crate) fn run(host: &str, port: u16, session: &mut Session<'_>) -> Result<(), GnssError> {
    let mut stream = connect(host, port, session)?;
    stream
        .set_read_timeout(Some(session.env.options.read_timeout))
        .and_then(|()| stream.set_nodelay(true))
        .and_then(|()| stream.write_all(WATCH_COMMAND.as_bytes()))
        .and_then(|()| stream.flush())
        .map_err(|error| GnssError::Connect(error.to_string()))?;
    (session.emit)(GnssEvent::Connected(format!("gpsd {host}:{port}")));
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let mut sky: Option<Sky> = None;
    let mut last_message = Instant::now();
    loop {
        session.check()?;
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => return Err(GnssError::Io("gpsd closed the connection".into())),
            Ok(_) if line.ends_with(b"\n") => {
                last_message = Instant::now();
                if let Ok(text) = std::str::from_utf8(&line) {
                    handle(text.trim(), &mut sky, session);
                }
                line.clear();
            }
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) => {}
            Err(error) => return Err(GnssError::Io(error.to_string())),
        }
        if line.len() > MAX_LINE {
            line.clear();
        }
        if last_message.elapsed() > session.env.options.gpsd_silence {
            return Err(GnssError::NoFix(format!(
                "gpsd sent nothing for {} s",
                session.env.options.gpsd_silence.as_secs_f64()
            )));
        }
    }
}

fn handle(text: &str, sky: &mut Option<Sky>, session: &mut Session<'_>) {
    if text.is_empty() {
        return;
    }
    match parse_message(text) {
        Ok(Message::Sky(update)) => *sky = Some(update),
        Ok(Message::Tpv(tpv)) => {
            let received_at = (session.env.now)();
            match fix_from_tpv(&tpv, sky.as_ref(), received_at) {
                Ok(fix) => (session.emit)(GnssEvent::Fix(fix)),
                Err(reason) => (session.emit)(GnssEvent::NoFix(reason.describe().to_owned())),
            }
        }
        Ok(Message::Other) => {}
        Err(error) => tracing::debug!(%error, "gpsd line skipped"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> jiff::Timestamp {
        "2027-03-20T22:00:00Z".parse().unwrap()
    }

    #[test]
    fn tpv_with_a_3d_fix_becomes_a_fix_with_sky_data() {
        let tpv = parse_message(
            r#"{"class":"TPV","device":"/dev/ttyACM0","mode":3,"time":"2027-03-20T12:35:19.000Z","lat":48.1173,"lon":11.5167,"altHAE":592.4,"altMSL":545.4,"status":2}"#,
        )
        .unwrap();
        let sky = parse_message(
            r#"{"class":"SKY","hdop":0.9,"satellites":[{"PRN":1,"used":true},{"PRN":2,"used":false},{"PRN":3,"used":true}]}"#,
        )
        .unwrap();
        let (Message::Tpv(tpv), Message::Sky(sky)) = (tpv, sky) else {
            panic!("wrong classes");
        };
        let fix = fix_from_tpv(&tpv, Some(&sky), at()).unwrap();
        assert!((fix.elevation_m - 545.4).abs() < 1e-9, "altMSL wins");
        assert_eq!(fix.quality, FixQuality::Dgps);
        assert_eq!(fix.satellites, Some(2));
        assert_eq!(fix.hdop, Some(0.9));
        assert_eq!(fix.utc, Some("2027-03-20T12:35:19Z".parse().unwrap()));
    }

    #[test]
    fn mode_2_and_no_fix_are_rejected() {
        let two = Tpv {
            mode: 2,
            latitude_deg: Some(1.0),
            longitude_deg: Some(2.0),
            altitude_m: None,
            time: None,
            status: None,
        };
        assert_eq!(fix_from_tpv(&two, None, at()), Err(NoFix::TwoDimensional));
        let none = Tpv {
            mode: 1,
            ..two.clone()
        };
        assert_eq!(fix_from_tpv(&none, None, at()), Err(NoFix::Invalid));
        let simulated = Tpv {
            mode: 3,
            altitude_m: Some(1.0),
            status: Some(8),
            ..two
        };
        assert_eq!(fix_from_tpv(&simulated, None, at()), Err(NoFix::Untrusted));
    }

    #[test]
    fn other_classes_and_garbage() {
        assert_eq!(
            parse_message(r#"{"class":"VERSION","release":"3.25"}"#).unwrap(),
            Message::Other
        );
        assert!(parse_message("not json").is_err());
        assert!(parse_message(r#"{"mode":3}"#).is_err());
    }
}
