// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXDevice.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXDevice.Commands.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/ProxiskyUmiDevice.cs

//! The commands of an `OnStepX` controller. Everything here blocks for the reply.

use std::borrow::Cow;
use std::time::Instant;

use ferrosky_core::coords::Site;
use ferrosky_core::units::Angle;
use ferrosky_equipment::{GuideDirection, TrackingMode};
use jiff::{SignedDuration, Timestamp, civil, tz::TimeZone};

use crate::error::{CommandError, GotoError, OnStepError};
use crate::format::{self, parse_sexagesimal};
use crate::status::{Compensation, Status};
use crate::transport::Transport;

/// `OnStepX` version numbers start at 10; classic `OnStep` reports its status differently.
const MIN_MAJOR_VERSION: u32 = 10;
/// Longest pulse `:Mg` takes.
pub(crate) const MAX_PULSE_MS: u32 = 9999;
/// The move rates `:R0#` to `:R7#` as multiples of sidereal; `:R8#` is half the slew speed,
/// `:R9#` the slew speed.
pub(crate) const SIDEREAL_MOVE_RATES: [f64; 8] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 20.0, 48.0];

type Result<T> = std::result::Result<T, OnStepError>;

/// The controller's `:GVP#`, `:GVN#`, `:GVD#` and `:GVT#` replies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Identification {
    pub(crate) product: String,
    pub(crate) version: String,
    pub(crate) date: String,
    pub(crate) time: String,
}

impl Identification {
    fn major_version(&self) -> Option<u32> {
        let (major, _) = self.version.split_once('.')?;
        major
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| major.parse().ok())
            .flatten()
    }

    /// "On-Step", with or without the hyphen.
    fn is_onstep(&self) -> bool {
        self.product
            .replace(['-', ' '], "")
            .to_ascii_lowercase()
            .contains("onstep")
    }
}

/// The side of the pier gotos prefer. `Best` stays on the current side as long as the limits
/// allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreferredPierSide {
    East,
    West,
    Best,
}

impl PreferredPierSide {
    pub(crate) const ALL: [Self; 3] = [Self::East, Self::West, Self::Best];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::East => "East",
            Self::West => "West",
            Self::Best => "Best",
        }
    }

    fn letter(self) -> &'static str {
        &self.name()[..1]
    }
}

pub(crate) struct Device {
    transport: Transport,
    identification: Identification,
}

impl Device {
    /// Check that an `OnStepX` controller answers.
    pub(crate) fn connect(transport: Transport) -> Result<Self> {
        if !handshake(&transport)? {
            return Err(OnStepError::WrongDevice(format!(
                "no OnStep controller answers on {}",
                transport.name()
            )));
        }
        let identification = Identification {
            product: read_text(&transport, ":GVP#")?,
            version: read_text(&transport, ":GVN#")?,
            date: read_text(&transport, ":GVD#")?,
            time: read_text(&transport, ":GVT#")?,
        };
        if !identification.is_onstep() {
            return Err(OnStepError::WrongDevice(format!(
                "the device on {} is not an OnStep mount: it calls itself {:?}",
                transport.name(),
                identification.product
            )));
        }
        if identification
            .major_version()
            .is_none_or(|major| major < MIN_MAJOR_VERSION)
        {
            return Err(OnStepError::WrongDevice(format!(
                "the mount on {} has OnStep firmware {:?}; this driver needs OnStepX \
                 {MIN_MAJOR_VERSION} or later. Connect it through INDI instead",
                transport.name(),
                identification.version
            )));
        }
        tracing::info!(
            port = transport.name(),
            product = identification.product,
            version = identification.version,
            build = %format_args!("{} {}", identification.date, identification.time),
            "OnStep mount found"
        );
        transport.set_identity(&identification.product, &identification.version);
        Ok(Self {
            transport,
            identification,
        })
    }

    pub(crate) fn identification(&self) -> &Identification {
        &self.identification
    }

    /// See [`Transport::stops`].
    pub(crate) fn stops(&self) -> u64 {
        self.transport.stops()
    }

    pub(crate) fn status(&self) -> Result<Status> {
        let reply = self.transport.send_for_string(":GU#")?;
        if reply.terminated
            && let Some(status) = Status::parse(&reply.text)
        {
            return Ok(status);
        }
        Err(invalid(":GU#", reply.text))
    }

    /// Right ascension in hours.
    pub(crate) fn right_ascension(&self) -> Result<f64> {
        self.read_sexagesimal(":GR#")
    }

    /// Declination in degrees.
    pub(crate) fn declination(&self) -> Result<f64> {
        self.read_sexagesimal(":GD#")
    }

    /// Altitude in degrees.
    pub(crate) fn altitude(&self) -> Result<f64> {
        self.read_sexagesimal(":GA#")
    }

    /// Azimuth in degrees.
    pub(crate) fn azimuth(&self) -> Result<f64> {
        self.read_sexagesimal(":GZ#")
    }

    /// Local sidereal time in hours.
    pub(crate) fn sidereal_time(&self) -> Result<f64> {
        self.read_sexagesimal(":GS#")
    }

    /// The pulse-guide rate as a multiple of sidereal, from `:GX90#` or the index in `:GU#`.
    pub(crate) fn pulse_rate(&self) -> Result<Option<f64>> {
        match self.read_number(":GX90#")? {
            Some(rate) => Ok(Some(rate)),
            None => Ok(self.status()?.pulse_rate()),
        }
    }

    /// The goto speed in degrees per second.
    pub(crate) fn slew_speed(&self) -> Result<Option<f64>> {
        Ok(self.read_number(":GX97#")?.filter(|speed| *speed > 0.0))
    }

    /// The site without its elevation; the controller counts longitude positive west. Zero in
    /// both is a controller nobody has told.
    pub(crate) fn site(&self) -> Result<Option<(f64, f64)>> {
        let latitude = self.read_sexagesimal_or(":GtH#", ":Gt#")?;
        let west = self.read_sexagesimal_or(":GgH#", ":Gg#")?;
        if !(-90.0..=90.0).contains(&latitude) {
            return Err(invalid(":GtH#", latitude.to_string()));
        }
        Ok((latitude != 0.0 || west != 0.0).then_some((latitude, -west)))
    }

    /// Site elevation in metres.
    pub(crate) fn elevation(&self) -> Result<Option<f64>> {
        self.read_number(":Gv#")
    }

    pub(crate) fn set_site(&self, site: &Site) -> Result<()> {
        let west = (360.0 - site.longitude.deg()).rem_euclid(360.0);
        self.expect_accepted(&format!(":Sg{}#", format::site_longitude(west)))?;
        self.expect_accepted(&format!(
            ":St{}#",
            format::site_latitude(site.latitude.deg())
        ))
    }

    pub(crate) fn set_elevation(&self, metres: f64) -> Result<()> {
        self.expect_accepted(&format!(":Sv{metres:+.1}#"))
    }

    /// The controller's clock: `None` when it says that date and time are not set, and then it
    /// refuses every goto.
    pub(crate) fn clock(&self) -> Result<Option<(Timestamp, Instant)>> {
        if self.transport.send_for_char(":GX89#", None)? == Some('1') {
            return Ok(None);
        }
        let mut date = read_text(&self.transport, ":GC#")?;
        let mut time = read_text(&self.transport, ":GL#")?;
        let mut read_at = Instant::now();
        // Around local midnight the old date must not go with the new time.
        let after = read_text(&self.transport, ":GC#")?;
        if after != date {
            date = after;
            time = read_text(&self.transport, ":GL#")?;
            read_at = Instant::now();
        }
        // What to add to local time for UTC.
        let offset = read_text(&self.transport, ":GG#")?;
        parse_clock(&date, &time, &offset)
            .map(|utc| Some((utc, read_at)))
            .ok_or_else(|| invalid(":GC#, :GL#, :GG#", format!("{date} {time} {offset}")))
    }

    /// The UTC offset, local time and local date, in this order.
    pub(crate) fn set_clock(&self, utc: Timestamp, zone_seconds: i32) -> Result<()> {
        let local = TimeZone::UTC.to_datetime(
            utc.checked_add(SignedDuration::from_secs(i64::from(zone_seconds)))
                .unwrap_or(utc),
        );
        self.expect_accepted(&format!(":SG{}#", format::utc_offset(zone_seconds)))?;
        self.expect_accepted(&format!(":SL{}#", local.strftime("%H:%M:%S")))?;
        self.expect_accepted(&format!(":SC{}#", local.strftime("%m/%d/%y")))
    }

    /// Set the target and start the goto. `None` when `:MS#` stayed without an answer: the goto
    /// may run all the same.
    pub(crate) fn goto(&self, target: (f64, f64), stops: u64) -> Result<Option<GotoError>> {
        self.set_target(target)?;
        match self.transport.send_for_char(":MS#", Some(stops))? {
            None => Ok(None),
            Some(reply) => reply
                .to_digit(10)
                .map(|code| Some(GotoError(code)))
                .ok_or_else(|| invalid(":MS#", reply.to_string())),
        }
    }

    /// Set the target and sync to it.
    pub(crate) fn sync(&self, target: (f64, f64)) -> Result<GotoError> {
        self.set_target(target)?;
        let reply = self.transport.send_for_string(":CM#")?;
        if reply.terminated {
            if reply.text == "N/A" {
                return Ok(GotoError::NONE);
            }
            if let Some(code) = reply
                .text
                .strip_prefix('E')
                .and_then(|rest| rest.chars().next()?.to_digit(10))
            {
                // `E0` is no code the controller has for a success.
                return Ok(GotoError(if code == 0 { 9 } else { code }));
            }
        }
        Err(invalid(":CM#", reply.text))
    }

    /// Stop any goto, move and pulse. Overtakes everything.
    pub(crate) fn stop(&self) -> Result<()> {
        self.transport.send_stop(":Q#")
    }

    /// Stop moving towards `direction`. Overtakes everything.
    pub(crate) fn stop_move(&self, direction: GuideDirection) -> Result<()> {
        self.transport
            .send_stop(&format!(":Q{}#", letter(direction)))
    }

    /// Start the slew to the park position. `false` without an answer: the status decides.
    pub(crate) fn park(&self, stops: u64) -> Result<bool> {
        self.accepted_or_unanswered(":hP#", Some(stops))
    }

    /// `false` without an answer: the controller may have unparked, the status decides.
    pub(crate) fn unpark(&self) -> Result<bool> {
        self.accepted_or_unanswered(":hR#", None)
            .map_err(|error| match error {
                // The answer while the controller postpones the unpark.
                OnStepError::Refused {
                    command,
                    code: Some(CommandError::PARKED),
                    ..
                } => OnStepError::Refused {
                    command,
                    code: Some(CommandError::PARKED),
                    reason: Cow::Borrowed(
                        "date and time not set, the controller postpones the unpark",
                    ),
                },
                error => error,
            })
    }

    pub(crate) fn set_park_position(&self) -> Result<()> {
        self.expect_accepted(":hQ#")
    }

    /// Start the move to the home position. It has no reply but records its error. `false` when
    /// that is unreadable.
    pub(crate) fn find_home(&self, stops: u64) -> Result<bool> {
        match self.transport.send_blind_then_error(":hC#", Some(stops))? {
            Some(CommandError(0)) => Ok(true),
            None => Ok(false),
            error => Err(OnStepError::refused(":hC#", error)),
        }
    }

    pub(crate) fn set_tracking(&self, enabled: bool) -> Result<()> {
        self.expect_accepted(if enabled { ":Te#" } else { ":Td#" })
    }

    /// Select a rate; all but sidereal turn rate compensation off.
    pub(crate) fn set_tracking_rate(&self, rate: TrackingMode) -> Result<()> {
        let command = match rate {
            TrackingMode::Lunar => ":TL#",
            TrackingMode::Solar => ":TS#",
            TrackingMode::King => ":TK#",
            TrackingMode::Sidereal | TrackingMode::Stopped => ":TQ#",
        };
        self.transport.send_blind(command, None)
    }

    /// The tracking rate offsets in arcseconds per sidereal second, RA counted in RA; `None`
    /// from a controller without them (classic `OnStep`).
    pub(crate) fn rate_offsets(&self) -> Result<Option<(f64, f64)>> {
        let read = |command| -> Result<Option<f64>> {
            let reply = self.transport.send_for_string(command)?;
            Ok(reply
                .terminated
                .then(|| reply.text.parse::<f64>().ok())
                .flatten())
        };
        let Some(ra) = read(":GXTR#")? else {
            return Ok(None);
        };
        Ok(read(":GXTD#")?.map(|dec| (ra, dec)))
    }

    /// Set the offsets added to the tracking rate, in the units of [`Self::rate_offsets`].
    pub(crate) fn set_rate_offsets(&self, ra: f64, dec: f64) -> Result<()> {
        self.expect_accepted(&format!(":SXTR,{ra:.6}#"))?;
        self.expect_accepted(&format!(":SXTD,{dec:.6}#"))
    }

    /// Rate compensation; also selects the sidereal rate.
    pub(crate) fn set_compensation(&self, compensation: Compensation) -> Result<()> {
        let (kind, dual) = match compensation {
            Compensation::None => return self.expect_accepted(":Tn#"),
            Compensation::Refraction { dual } => (":Tr#", dual),
            Compensation::Model { dual } => (":To#", dual),
        };
        self.expect_accepted(kind)?;
        self.expect_accepted(if dual { ":T2#" } else { ":T1#" })
    }

    pub(crate) fn preferred_pier_side(&self) -> Result<Option<PreferredPierSide>> {
        let reply = self.transport.send_for_string(":GX96#")?;
        Ok(PreferredPierSide::ALL
            .into_iter()
            .find(|side| reply.terminated && reply.text == side.letter()))
    }

    pub(crate) fn set_preferred_pier_side(&self, side: PreferredPierSide) -> Result<()> {
        self.expect_accepted(&format!(":SX96,{}#", side.letter()))
    }

    /// The lowest and highest altitude in whole degrees.
    pub(crate) fn altitude_limits(&self) -> Result<Option<(i32, i32)>> {
        let min = self.read_degrees(":Gh#")?;
        let max = self.read_degrees(":Go#")?;
        Ok(min.zip(max))
    }

    /// The controller takes -30 to 30 degrees.
    pub(crate) fn set_lowest_altitude(&self, degrees: i32) -> Result<()> {
        self.expect_accepted(&format!(":Sh{degrees:+03}#"))
    }

    /// The controller takes 60 to 90 degrees.
    pub(crate) fn set_highest_altitude(&self, degrees: i32) -> Result<()> {
        self.expect_accepted(&format!(":So{degrees:02}#"))
    }

    /// How far past the meridian the mount may track on the east and west side of the pier, in
    /// degrees. The controller keeps whole minutes of time (0.25 degrees).
    pub(crate) fn meridian_limits(&self) -> Result<Option<(f64, f64)>> {
        let east = self.read_number(":GXE9#")?;
        let west = self.read_number(":GXEA#")?;
        Ok(east.zip(west).map(|(east, west)| (east / 4.0, west / 4.0)))
    }

    /// See [`Self::meridian_limits`]; `east` selects the side.
    pub(crate) fn set_meridian_limit(&self, east: bool, degrees: f64) -> Result<()> {
        let name = if east { "E9" } else { "EA" };
        let minutes = (degrees * 4.0).round() as i64;
        self.expect_accepted(&format!(":SX{name},{minutes}#"))
    }

    /// The rate of [`Self::start_move`]. The controller makes `:R0#` to `:R2#` the pulse-guide
    /// rate too.
    pub(crate) fn set_move_rate(&self, index: usize) -> Result<()> {
        self.transport.send_blind(&format!(":R{index}#"), None)
    }

    /// Move at the move rate until stopped.
    pub(crate) fn start_move(&self, direction: GuideDirection, stops: u64) -> Result<()> {
        self.transport
            .send_blind(&format!(":M{}#", letter(direction)), Some(stops))
    }

    /// Stop moving towards `direction` before a move the other way. Unlike [`Self::stop_move`] it
    /// takes its turn and does not cancel the moves asked for before it.
    pub(crate) fn halt_move(&self, direction: GuideDirection) -> Result<()> {
        self.transport
            .send_blind(&format!(":Q{}#", letter(direction)), None)
    }

    /// A guide pulse of 1 to [`MAX_PULSE_MS`] milliseconds, sent past a command waiting for its
    /// reply. The controller runs a pulse of 0 ms for days, so that is never sent. Returns when
    /// the command is on the line, the moment the controller starts the pulse.
    pub(crate) fn pulse(&self, direction: GuideDirection, ms: u32) -> Result<Instant> {
        let ms = ms.clamp(1, MAX_PULSE_MS);
        self.transport
            .send_blind_now(&format!(":Mg{}{ms:04}#", letter(direction)))
    }

    /// The model and vendor firmware of a Proxisky `UMi`, such as `UMi17S|1.0.7`.
    pub(crate) fn proxisky_model(&self) -> Result<Option<String>> {
        let reply = self.transport.send_for_string(":Pbvg#")?;
        Ok((reply.terminated && !matches!(reply.text.as_str(), "" | "0")).then_some(reply.text))
    }

    fn set_target(&self, (ra_hours, dec_degrees): (f64, f64)) -> Result<()> {
        self.expect_accepted(&format!(":Sr{}#", format::right_ascension(ra_hours)))?;
        self.expect_accepted(&format!(":Sd{}#", format::declination(dec_degrees)))
    }

    fn accepted_or_unanswered(&self, command: &str, stops: Option<u64>) -> Result<bool> {
        match self.transport.send_for_char_with_error(command, stops)? {
            (Some('1'), _) => Ok(true),
            (Some('0'), code) => Err(refused(command, code)),
            (Some(reply), _) => Err(invalid(command, reply.to_string())),
            (None, _) => Ok(false),
        }
    }

    fn expect_accepted(&self, command: &str) -> Result<()> {
        if self.accepted_or_unanswered(command, None)? {
            Ok(())
        } else {
            Err(OnStepError::NoReply(command.to_owned()))
        }
    }

    fn read_sexagesimal(&self, command: &str) -> Result<f64> {
        let reply = self.transport.send_for_string(command)?;
        // A bare "0" parses as a number; the missing '#' makes it the error reply.
        reply
            .terminated
            .then(|| parse_sexagesimal(&reply.text))
            .flatten()
            .ok_or_else(|| invalid(command, reply.text))
    }

    fn read_sexagesimal_or(&self, command: &str, fallback: &str) -> Result<f64> {
        match self.read_sexagesimal(command) {
            Err(OnStepError::InvalidReply { .. }) => self.read_sexagesimal(fallback),
            result => result,
        }
    }

    /// `None` when the controller does not know the value.
    fn read_number(&self, command: &str) -> Result<Option<f64>> {
        let reply = self.transport.send_for_string(command)?;
        Ok(reply
            .terminated
            .then(|| reply.text.trim().parse().ok())
            .flatten()
            .filter(|value: &f64| value.is_finite()))
    }

    /// `+10*`, `-5*` or `85*`.
    fn read_degrees(&self, command: &str) -> Result<Option<i32>> {
        let reply = self.transport.send_for_string(command)?;
        Ok(reply
            .terminated
            .then(|| reply.text.trim_end_matches('*').parse().ok())
            .flatten())
    }
}

/// The LX200 ACK, and if that goes unanswered `:GVP#` twice, which clears the garbage a
/// controller can start up with: the first is answered with `0`, the second with the name.
fn handshake(transport: &Transport) -> Result<bool> {
    if answers_ack(transport)? {
        return Ok(true);
    }
    if transport.send_for_char(":GVP#", None)? == Some('0')
        && transport.send_for_char(":GVP#", None)? != Some('0')
    {
        return answers_ack(transport);
    }
    Ok(false)
}

fn answers_ack(transport: &Transport) -> Result<bool> {
    for _ in 0..2 {
        if transport.send_for_char("\u{6}", None)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_text(transport: &Transport, command: &str) -> Result<String> {
    let reply = transport.send_for_string(command)?;
    if reply.terminated {
        Ok(reply.text)
    } else {
        Err(invalid(command, reply.text))
    }
}

/// `MM/DD/YY` and `HH:MM:SS` local, and the offset to UTC.
fn parse_clock(date: &str, time: &str, offset: &str) -> Option<Timestamp> {
    let mut fields = date.split('/').map(str::parse::<i8>);
    let month = fields.next()?.ok()?;
    let day = fields.next()?.ok()?;
    let year = fields.next()?.ok()?;
    if fields.next().is_some() {
        return None;
    }
    let day = civil::Date::new(2000 + i16::from(year), month, day).ok()?;
    let hours = parse_sexagesimal(time)? + parse_sexagesimal(offset)?;
    // The clock has whole seconds.
    let seconds = SignedDuration::from_secs((hours * 3600.0).round() as i64);
    let midnight = TimeZone::UTC
        .to_timestamp(day.to_datetime(civil::Time::midnight()))
        .ok()?;
    midnight.checked_add(seconds).ok()
}

fn letter(direction: GuideDirection) -> char {
    match direction {
        GuideDirection::North => 'n',
        GuideDirection::South => 's',
        GuideDirection::East => 'e',
        GuideDirection::West => 'w',
    }
}

/// "No error" after a `0` means that a later command reset the reason.
fn refused(command: &str, code: Option<CommandError>) -> OnStepError {
    OnStepError::refused(command, code.filter(|code| code.0 != 0))
}

fn invalid(command: &str, reply: String) -> OnStepError {
    if reply.is_empty() {
        OnStepError::NoReply(command.to_owned())
    } else {
        OnStepError::InvalidReply {
            command: command.to_owned(),
            reply,
        }
    }
}

/// A position from the controller's degrees.
pub(crate) fn site(latitude: f64, longitude: f64, elevation_m: f64) -> Site {
    Site {
        latitude: Angle::from_deg(latitude),
        longitude: Angle::from_deg(longitude).wrap_pm180(),
        elevation_m,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_is_local_time_plus_the_offset() {
        // A UMi17S at 22:57 CEST.
        let utc = parse_clock("10/09/26", "22:57:00", "-02:00").unwrap();
        assert_eq!(utc.to_string(), "2026-10-09T20:57:00Z");
        let utc = parse_clock("12/31/26", "20:30:05", "+05:00").unwrap();
        assert_eq!(utc.to_string(), "2027-01-01T01:30:05Z");
        assert!(parse_clock("13/01/26", "00:00:00", "+00:00").is_none());
        assert!(parse_clock("0", "00:00:00", "+00:00").is_none());
    }
}
