// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/RotatorSDKs/WandererRotatorSDK/WandererRotatorSDK.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyRotator/WandererRotator.cs
// Ported-From: https://github.com/nitr57/WandererRotatorSDK@dbf088b370b8add54f14b556f577a17cc45a0b20 WandererRotatorProtocol.cpp
// Ported-From: https://github.com/nitr57/WandererRotatorSDK@dbf088b370b8add54f14b556f577a17cc45a0b20 WandererRotatorSDK.cpp

//! Wanderer Astro rotators Lite and Mini (19200 8N1, CH340).
//!
//! Commands are numbers. While the motor runs the device sends nothing and any input ends the
//! move; it reports the rotation and the new angle once it stops. Fields end with `A`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    DeviceProperty, DeviceThread, PropertyType, RotatorCaps, RotatorDriver, RotatorStatus,
};
use serde_json::{Map, Value, json};

use super::{CAPS, normalize};
use crate::link::SerialLink;
use crate::port::{Opener, Registry, Resident, unplugged};

const NAME: &str = "Wanderer rotator";
const BAUD: u32 = 19_200;
const TIMEOUT: Duration = Duration::from_millis(250);
const QUERY: &[u8] = b"1500001\n";
const QUERY_ATTEMPTS: u32 = 4;
/// Steps one command can carry; larger moves are split.
const MAX_STEPS_PER_COMMAND: i64 = 499_999;
/// Pause before the next segment of a move.
const SEGMENT_GAP: Duration = Duration::from_millis(100);
/// How long the final report may take after a stop.
const STOP_REPLY: Duration = Duration::from_secs(3);
/// How long the second field of a report may take.
const SECOND_FIELD: Duration = Duration::from_secs(3);
/// How far from start plus angle a finished move may end.
const END_TOLERANCE: f64 = 1.0;
const PUMP: Duration = Duration::from_millis(50);
const MAX_REPORT: usize = 64;

/// Time a segment may take: half the measured speed of a Lite plus slack, at least 90 s.
fn reply_timeout(steps: i64) -> Duration {
    Duration::from_millis((10_000 + steps.unsigned_abs() / 2).max(90_000))
}

fn steps_per_degree(model: &str) -> i64 {
    if model.contains("Mini") {
        1142
    } else if model.contains("Lite") {
        if model.contains("V2") { 1199 } else { 1155 }
    } else {
        tracing::warn!(
            model,
            "unknown Wanderer rotator model, assuming 1155 steps per degree"
        );
        1155
    }
}

/// The reply to a status query.
#[derive(Clone, Debug, PartialEq)]
struct Info {
    model: String,
    firmware: u32,
    /// Mechanical angle in thousandths of a degree.
    angle: i64,
    /// Backlash in degrees.
    backlash: f64,
    reverse: bool,
}

fn float(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn field(link: &mut dyn SerialLink) -> Option<String> {
    link.read_until(b'A')
        .ok()
        .map(|text| text.trim().to_owned())
}

/// End a move that may still run: its report is read and dropped.
fn stop_and_drain(link: &mut dyn SerialLink) -> std::io::Result<()> {
    link.discard_input()?;
    link.write_all(b"stop")?;
    // A moving device answers within about 50 ms; a standing one not at all.
    let _ = link.read_until(b'\r');
    link.discard_input()
}

fn query(link: &mut dyn SerialLink) -> Option<Info> {
    for _ in 0..QUERY_ATTEMPTS {
        link.discard_input().ok()?;
        link.write_all(QUERY).ok()?;
        let Some(first) = field(link) else {
            continue;
        };
        let Some(model) = first.strip_prefix("WandererRotator") else {
            if float(&first).is_some() {
                // The move report: the query ended a running move, and a number received
                // mid-move starts a new one. Stop that before asking again.
                stop_and_drain(link).ok()?;
            }
            continue;
        };
        let model = model.to_owned();
        let parsed = (|| {
            Some(Info {
                model,
                firmware: field(link)?.parse().ok()?,
                angle: field(link)?.parse().ok()?,
                backlash: float(&field(link)?)?,
                reverse: field(link)?.parse::<i32>().ok()? != 0,
            })
        })();
        if parsed.is_some() {
            return parsed;
        }
    }
    None
}

/// Whether a Wanderer rotator is on `port`.
pub(crate) fn probe(open: &Opener, port: &str) -> bool {
    open(port, BAUD, TIMEOUT).is_ok_and(|mut link| query(link.as_mut()).is_some())
}

#[expect(
    clippy::cast_precision_loss,
    reason = "angles and steps are far below 2^52"
)]
fn real(value: i64) -> f64 {
    value as f64
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "callers bound the value to a few million"
)]
fn rounded(value: f64) -> i64 {
    value.round() as i64
}

/// A running move.
struct Motion {
    /// Segments still to send after the running one.
    segments: VecDeque<i64>,
    deadline: Instant,
    /// The rotation field of a report was read; the angle follows.
    rotated: bool,
    /// When to send the next segment.
    next_at: Option<Instant>,
    stopped: bool,
    /// Mechanical angle the move should end at.
    expected: f64,
}

#[derive(Default)]
struct Overshoot {
    enabled: bool,
    degrees: f64,
    /// Overshoot on negative instead of positive moves.
    negative: bool,
}

struct Session {
    port: String,
    open: Opener,
    registry: Registry,
    link: Option<Box<dyn SerialLink>>,
    token: Option<Arc<Resident>>,
    lost: bool,
    info: Option<Info>,
    steps_per_degree: i64,
    overshoot: Overshoot,
    /// Logical minus mechanical angle, set by sync.
    offset: f64,
    motion: Option<Motion>,
    /// A failed move, reported by the next status.
    failure: Option<DeviceError>,
    buffer: Vec<u8>,
}

impl Session {
    fn new(port: String, open: Opener, registry: Registry) -> Self {
        Self {
            port,
            open,
            registry,
            link: None,
            token: None,
            lost: false,
            info: None,
            steps_per_degree: 0,
            overshoot: Overshoot::default(),
            offset: 0.0,
            motion: None,
            failure: None,
            buffer: Vec::new(),
        }
    }

    fn close(&mut self) {
        self.link = None;
        self.token = None;
        self.motion = None;
    }

    fn lose(&mut self) -> DeviceError {
        self.close();
        self.lost = true;
        unplugged(NAME)
    }

    fn link(&mut self) -> DeviceResult<&mut Box<dyn SerialLink>> {
        if self.lost {
            return Err(unplugged(NAME));
        }
        self.link.as_mut().ok_or_else(DeviceError::not_connected)
    }

    fn connect(&mut self) -> DeviceResult<(u32, String)> {
        self.close();
        self.lost = false;
        self.failure = None;
        let slot = self.registry.port(&self.port);
        let mut slot = slot.lock();
        slot.require_free(&self.port)?;
        let mut link = (self.open)(&self.port, BAUD, TIMEOUT)?;
        // The rotator may still move; a query would start an unwanted one.
        let info = stop_and_drain(link.as_mut())
            .ok()
            .and_then(|()| query(link.as_mut()))
            .ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::Driver,
                    format!("no Wanderer rotator answers on {}", self.port),
                )
            })?;
        let result = (info.firmware, info.model.clone());
        self.steps_per_degree = steps_per_degree(&info.model);
        self.info = Some(info);
        self.link = Some(link);
        let token = Arc::new(Resident::WandererRotator);
        slot.user = Arc::downgrade(&token);
        self.token = Some(token);
        Ok(result)
    }

    fn mechanical(&self) -> DeviceResult<f64> {
        let info = self.info.as_ref().ok_or_else(DeviceError::not_connected)?;
        Ok(normalize(real(info.angle) / 1000.0))
    }

    fn write(&mut self, command: &str) -> DeviceResult<()> {
        let link = self.link()?;
        let sent = link
            .discard_input()
            .and_then(|()| link.write_all(command.as_bytes()));
        self.buffer.clear();
        sent.map_err(|_| self.lose())
    }

    fn require_standing(&self) -> DeviceResult<()> {
        if self.motion.is_some() {
            return Err(DeviceError::busy("the rotator is moving"));
        }
        Ok(())
    }

    /// Read the move report, send further segments and give up on a silent device.
    fn pump(&mut self, now: Instant) -> DeviceResult<()> {
        let data = self.link()?.read_available();
        let Ok(data) = data else {
            return Err(self.lose());
        };
        if self.motion.is_none() {
            return Ok(());
        }
        self.buffer.extend_from_slice(&data);
        while let Some(end) = self.buffer.iter().position(|&b| b == b'A') {
            let token: Vec<u8> = self.buffer.drain(..=end).collect();
            let text = String::from_utf8_lossy(&token[..end]).trim().to_owned();
            let Some(motion) = self.motion.as_mut() else {
                return Ok(());
            };
            if !motion.rotated {
                if float(&text).is_none() {
                    return self.recover();
                }
                motion.rotated = true;
                motion.deadline = motion.deadline.min(now + SECOND_FIELD);
                continue;
            }
            let Ok(angle) = text.parse::<i64>() else {
                return self.recover();
            };
            motion.rotated = false;
            let more = !motion.segments.is_empty();
            if more {
                motion.next_at = Some(now + SEGMENT_GAP);
                motion.deadline = now + SECOND_FIELD;
            }
            if let Some(info) = self.info.as_mut() {
                info.angle = angle;
            }
            if !more {
                self.finish();
            }
        }
        if self.buffer.len() > MAX_REPORT {
            return self.recover();
        }
        let Some(motion) = self.motion.as_mut() else {
            return Ok(());
        };
        if motion.next_at.is_some_and(|at| now >= at) {
            motion.next_at = None;
            if let Some(steps) = motion.segments.pop_front() {
                motion.deadline = now + reply_timeout(steps);
                return self.write(&format!("{}\n", 1_000_000 + steps));
            }
        }
        if now >= motion.deadline {
            return self.recover();
        }
        Ok(())
    }

    /// The report is missing or garbled: stop, read the position and end the move.
    fn recover(&mut self) -> DeviceResult<()> {
        let link = self.link()?;
        if stop_and_drain(link.as_mut()).is_err() {
            return Err(self.lose());
        }
        self.buffer.clear();
        let found = query(self.link()?.as_mut());
        let stopped = self.motion.as_ref().is_some_and(|m| m.stopped);
        if let Some(info) = found {
            self.info = Some(info);
            self.finish();
        } else {
            self.motion = None;
            if !stopped {
                self.failure = Some(DeviceError::new(
                    ErrorKind::Timeout,
                    "the rotator did not report the end of the move",
                ));
            }
        }
        Ok(())
    }

    /// End the move; one that stopped short of its target is a failure.
    fn finish(&mut self) {
        let Some(motion) = self.motion.take() else {
            return;
        };
        let Ok(end) = self.mechanical() else {
            return;
        };
        let off = (normalize(end - motion.expected + 180.0) - 180.0).abs();
        if !motion.stopped && off > END_TOLERANCE {
            self.failure = Some(DeviceError::new(
                ErrorKind::Driver,
                format!(
                    "the rotator stopped at {end:.2}°, {off:.1}° from the target {:.2}°",
                    motion.expected
                ),
            ));
        }
    }

    /// Start a move by `angle` degrees (`RotatorMove`).
    fn move_by(&mut self, angle: f64) -> DeviceResult<()> {
        // Wait for the report of a move that was just stopped.
        let start = Instant::now();
        while self.motion.as_ref().is_some_and(|m| m.stopped) && start.elapsed() < STOP_REPLY * 3 {
            std::thread::sleep(PUMP);
            self.pump(Instant::now())?;
        }
        self.require_standing()?;
        self.failure = None;
        let angle = if angle.abs() >= 360.0 {
            angle % 360.0
        } else {
            angle
        };
        let per_degree = real(self.steps_per_degree);
        let overshoot = &self.overshoot;
        let applies = overshoot.enabled
            && overshoot.degrees > 0.0
            && (if overshoot.negative {
                angle < 0.0
            } else {
                angle > 0.0
            });
        let past = if applies {
            overshoot.degrees.copysign(angle)
        } else {
            0.0
        };
        let mut segments = VecDeque::new();
        for degrees in [angle + past, -past] {
            let mut steps = rounded(degrees * per_degree);
            while steps != 0 {
                let chunk = steps.clamp(-MAX_STEPS_PER_COMMAND, MAX_STEPS_PER_COMMAND);
                segments.push_back(chunk);
                steps -= chunk;
            }
        }
        // Less than one step: the rotator would neither move nor answer.
        let Some(first) = segments.pop_front() else {
            return Ok(());
        };
        let expected = normalize(self.mechanical()? + angle);
        self.write(&format!("{}\n", 1_000_000 + first))?;
        self.motion = Some(Motion {
            segments,
            deadline: Instant::now() + reply_timeout(first),
            rotated: false,
            next_at: None,
            stopped: false,
            expected,
        });
        Ok(())
    }

    fn halt(&mut self) -> DeviceResult<()> {
        let now = Instant::now();
        self.pump(now)?;
        let Some(motion) = self.motion.as_mut() else {
            return Ok(());
        };
        motion.stopped = true;
        motion.segments.clear();
        if motion.next_at.take().is_some() {
            // Between two segments the motor stands.
            self.motion = None;
            return Ok(());
        }
        motion.deadline = motion.deadline.min(now + STOP_REPLY);
        // No input flush: it could drop the report being read.
        if self.link()?.write_all(b"stop").is_err() {
            return Err(self.lose());
        }
        Ok(())
    }

    fn status(&mut self) -> DeviceResult<RotatorStatus> {
        self.pump(Instant::now())?;
        if let Some(failure) = self.failure.take() {
            return Err(failure);
        }
        let mechanical = self.mechanical()?;
        Ok(RotatorStatus {
            position_deg: normalize(mechanical + self.offset),
            mechanical_position_deg: Some(mechanical),
            target_position_deg: self
                .motion
                .as_ref()
                .map(|m| normalize(m.expected + self.offset)),
            moving: self.motion.is_some(),
            reversed: self.info.as_ref().map(|i| i.reverse),
        })
    }

    fn set_reverse(&mut self, reversed: bool) -> DeviceResult<()> {
        self.require_standing()?;
        self.write(if reversed { "1700001\n" } else { "1700000\n" })?;
        if let Some(info) = self.info.as_mut() {
            info.reverse = reversed;
        }
        Ok(())
    }

    fn properties(&self) -> DeviceResult<Vec<DeviceProperty>> {
        let info = self.info.as_ref().ok_or_else(DeviceError::not_connected)?;
        let property =
            |name: &str, label: &str, ty, value: Value, max: Option<f64>| DeviceProperty {
                name: name.into(),
                label: label.into(),
                ty,
                value,
                writable: true,
                min: max.map(|_| 0.0),
                max,
                step: None,
                choices: None,
                unit: max.map(|_| "°".to_owned()),
            };
        Ok(vec![
            property(
                "backlash",
                "Backlash",
                PropertyType::Number,
                json!(info.backlash),
                Some(359.9),
            ),
            property(
                "overshoot",
                "Overshoot",
                PropertyType::Boolean,
                json!(self.overshoot.enabled),
                None,
            ),
            property(
                "overshootAngle",
                "Overshoot angle",
                PropertyType::Number,
                json!(self.overshoot.degrees),
                Some(359.9),
            ),
            property(
                "overshootNegative",
                "Overshoot on negative moves",
                PropertyType::Boolean,
                json!(self.overshoot.negative),
                None,
            ),
        ])
    }

    fn set_properties(&mut self, values: &Map<String, Value>) -> DeviceResult<()> {
        self.require_standing()?;
        let mut backlash = None;
        let mut overshoot = Overshoot { ..self.overshoot };
        // Validate everything before anything is applied.
        for (name, value) in values {
            let angle = value.as_f64().filter(|v| (0.0..=359.9).contains(v));
            let invalid = || DeviceError::invalid(format!("invalid value for {name}"));
            match name.as_str() {
                "backlash" => backlash = Some(angle.ok_or_else(invalid)?),
                "overshootAngle" => overshoot.degrees = angle.ok_or_else(invalid)?,
                "overshoot" => overshoot.enabled = value.as_bool().ok_or_else(invalid)?,
                "overshootNegative" => overshoot.negative = value.as_bool().ok_or_else(invalid)?,
                _ => return Err(DeviceError::invalid(format!("unknown property {name}"))),
            }
        }
        if let Some(degrees) = backlash {
            self.write(&format!("{}\n", 1_600_000 + rounded(degrees * 10.0)))?;
            if let Some(info) = self.info.as_mut() {
                info.backlash = real(rounded(degrees * 10.0)) / 10.0;
            }
        }
        self.overshoot = overshoot;
        Ok(())
    }
}

/// Rotator driver of the Wanderer rotators.
pub struct WandererRotator {
    thread: DeviceThread<Session>,
    connected: bool,
}

impl WandererRotator {
    pub(crate) fn new(port: &str, open: Opener, registry: Registry) -> DeviceResult<Self> {
        let port = port.to_owned();
        let thread = DeviceThread::spawn_pumped(
            "wanderer-rotator",
            PUMP,
            move || Ok(Session::new(port, open, registry)),
            |session: &mut Session| {
                // A lost port is reported by the next call.
                let _ = session.pump(Instant::now());
            },
        )?;
        Ok(Self {
            thread,
            connected: false,
        })
    }
}

impl RotatorDriver for WandererRotator {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (firmware, model) = self.thread.call(Session::connect).await?;
        let version = format!(
            "{}.{}.{}",
            (firmware >> 24) & 0xFF,
            (firmware >> 16) & 0xFF,
            (firmware >> 8) & 0xFF
        );
        tracing::info!(firmware, %version, %model, "Wanderer rotator connected");
        self.connected = true;
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.connected = false;
        self.thread
            .call(|session| {
                session.close();
                Ok(())
            })
            .await
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<RotatorCaps>> + Send {
        std::future::ready(if self.connected {
            Ok(CAPS)
        } else {
            Err(DeviceError::not_connected())
        })
    }

    async fn status(&mut self) -> DeviceResult<RotatorStatus> {
        self.thread.call(Session::status).await
    }

    async fn move_to(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.thread
            .call(move |session| {
                let logical = normalize(session.mechanical()? + session.offset);
                session.move_by(angle_deg - logical)
            })
            .await
    }

    async fn move_mechanical(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.thread
            .call(move |session| {
                let mechanical = session.mechanical()?;
                session.move_by(angle_deg - mechanical)
            })
            .await
    }

    async fn sync(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.thread
            .call(move |session| {
                session.pump(Instant::now())?;
                session.require_standing()?;
                session.offset = angle_deg - session.mechanical()?;
                Ok(())
            })
            .await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.thread.call(Session::halt).await
    }

    async fn set_reverse(&mut self, reversed: bool) -> DeviceResult<()> {
        self.thread
            .call(move |session| session.set_reverse(reversed))
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.thread.call(|session| session.properties()).await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.thread
            .call(move |session| session.set_properties(&values))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::mock::Mock;

    fn status_reply(angle: i64) -> String {
        format!("WandererRotatorLiteA16909060A{angle}A0.5A0A")
    }

    fn device() -> Mock {
        Mock::new(|command| (command == "1500001\n").then(|| status_reply(10_000)))
    }

    fn session(mock: &Mock) -> Session {
        let mut session = Session::new("COM5".into(), mock.opener(), Registry::default());
        session.connect().unwrap();
        mock.clear_writes();
        session
    }

    fn angle(session: &Session) -> f64 {
        session.mechanical().unwrap()
    }

    #[test]
    fn connect_stops_then_queries() {
        let mock = device();
        let mut session = Session::new("COM5".into(), mock.opener(), Registry::default());
        assert_eq!(session.connect().unwrap(), (16_909_060, "Lite".into()));
        assert_eq!(mock.writes(), ["stop", "1500001\n"]);
        assert_eq!(mock.bauds(), [19_200]);
        assert_eq!(session.steps_per_degree, 1155);
        let status = session.status().unwrap();
        assert!((status.position_deg - 10.0).abs() < 1e-9);
        assert_eq!(status.reversed, Some(false));
    }

    #[test]
    fn a_query_that_ends_a_move_stops_again() {
        let mut queries = 0;
        let mock = Mock::new(move |command| {
            if command != "1500001\n" {
                return None;
            }
            queries += 1;
            Some(if queries == 1 {
                "5.0A15000A".into()
            } else {
                status_reply(15_000)
            })
        });
        let mut session = Session::new("COM5".into(), mock.opener(), Registry::default());
        session.connect().unwrap();
        assert_eq!(mock.writes(), ["stop", "1500001\n", "stop", "1500001\n"]);
        assert_eq!(steps_per_degree("LiteV2"), 1199);
        assert_eq!(steps_per_degree("Mini"), 1142);
    }

    #[test]
    fn moves_arrive_by_report() {
        let mock = device();
        let mut session = session(&mock);
        session.move_by(20.0).unwrap();
        assert_eq!(mock.writes(), ["1023100\n"]);
        assert!(session.status().unwrap().moving);
        mock.feed("20.0A30");
        assert!(session.status().unwrap().moving);
        mock.feed("000A");
        let status = session.status().unwrap();
        assert!(!status.moving);
        assert!((status.position_deg - 30.0).abs() < 1e-9);
    }

    #[test]
    fn overshoot_and_long_moves_are_segmented() {
        let mock = device();
        let mut session = session(&mock);
        let values = json!({"overshoot": true, "overshootAngle": 2.0});
        session.set_properties(values.as_object().unwrap()).unwrap();
        session.move_by(10.0).unwrap();
        assert_eq!(mock.writes(), ["1013860\n"]);
        mock.feed("12.0A22000A");
        let now = Instant::now();
        session.pump(now).unwrap();
        session.pump(now + Duration::from_millis(150)).unwrap();
        assert_eq!(mock.writes()[1], "997690\n");
        mock.feed("-2.0A20000A");
        assert!(!session.status().unwrap().moving);
        assert!((angle(&session) - 20.0).abs() < 1e-9);
    }

    #[test]
    fn short_move_is_a_failure_and_halt_is_not() {
        let mock = device();
        let mut session = session(&mock);
        session.move_by(20.0).unwrap();
        mock.feed("5.0A15000A");
        assert_eq!(session.status().unwrap_err().kind, ErrorKind::Driver);
        assert!(!session.status().unwrap().moving);
        session.move_by(20.0).unwrap();
        mock.clear_writes();
        session.halt().unwrap();
        assert_eq!(mock.writes(), ["stop"]);
        assert!(session.status().unwrap().moving);
        mock.feed("2.0A17000A");
        assert!(!session.status().unwrap().moving);
    }

    #[test]
    fn silent_move_times_out_with_a_stop() {
        let mock = device();
        let mut session = session(&mock);
        session.move_by(20.0).unwrap();
        mock.clear_writes();
        session
            .pump(Instant::now() + Duration::from_secs(91))
            .unwrap();
        assert_eq!(mock.writes(), ["stop", "1500001\n"]);
        // The position read afterwards is not the target.
        assert_eq!(session.status().unwrap_err().kind, ErrorKind::Driver);
    }

    #[tokio::test]
    async fn driver_syncs_reverses_and_unplugs() {
        let mock = device();
        let mut rotator = WandererRotator::new("COM5", mock.opener(), Registry::default()).unwrap();
        rotator.connect().await.unwrap();
        mock.clear_writes();
        rotator.sync(100.0).await.unwrap();
        rotator.set_reverse(true).await.unwrap();
        let status = rotator.status().await.unwrap();
        assert!((status.position_deg - 100.0).abs() < 1e-9);
        assert_eq!(status.reversed, Some(true));
        rotator.move_to(90.0).await.unwrap();
        assert_eq!(mock.writes(), ["1700001\n", "988450\n"]);
        mock.unplug();
        let error = rotator.status().await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected);
        assert_eq!(mock.closed(), 1);
    }

    #[test]
    fn wrong_device_is_refused() {
        let mock = Mock::new(|_| None);
        let mut session = Session::new("COM5".into(), mock.opener(), Registry::default());
        assert_eq!(session.connect().unwrap_err().kind, ErrorKind::Driver);
        assert_eq!(mock.closed(), 1);
    }
}
