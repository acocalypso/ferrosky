// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/FlatDeviceSDKs/WandererCoverSDK/WandererCoverSDK.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyFlatDevice/WandererCover.cs
// Ported-From: https://github.com/nitr57/WandererCoverSDK@8b68adec430de2288f5a6e429d140396d46f595d WandererCoverProtocol.cpp
// Ported-From: https://github.com/nitr57/WandererCoverSDK@8b68adec430de2288f5a6e429d140396d46f595d WandererCoverSDK.cpp

//! Wanderer Astro cover with flat panel (19200 8N1, CH340).
//!
//! The device broadcasts its state as a line while it stands still and is silent while the
//! cover moves. Commands are numbers.

use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    CalibratorState, CoverState, DeviceProperty, DeviceThread, FlatDeviceCaps, FlatDeviceDriver,
    FlatDeviceStatus, PropertyType,
};
use serde_json::{Map, Value, json};

use crate::link::SerialLink;
use crate::port::{Opener, Registry, Resident, unplugged};

const NAME: &str = "Wanderer cover";
const BAUD: u32 = 19_200;
const TIMEOUT: Duration = Duration::from_millis(500);
/// How long the first broadcast may take.
const HANDSHAKE: Duration = Duration::from_millis(2500);
/// Pause before a command, so consecutive commands are not run together.
const WRITE_GAP: Duration = Duration::from_millis(100);
/// How often broadcasts are collected while idle.
const PUMP: Duration = Duration::from_millis(100);
/// A broadcast this soon after a move command was sent before the move started.
const MOVING_GRACE: Duration = Duration::from_millis(150);
/// How long the end the cover is leaving may still be reported.
const START_GRACE: Duration = Duration::from_secs(30);
/// How long "neither end" has to last before it counts as a stop.
const STOP_CONFIRM: Duration = Duration::from_secs(5);
/// Longest move (16 to 19 s are normal).
const MOVE_TIMEOUT: Duration = Duration::from_secs(60);
/// A standing cover that is silent this long is not answering.
const SILENCE: Duration = Duration::from_secs(10);
const MAX_BRIGHTNESS: u32 = 255;
/// Longest buffered broadcast.
const MAX_LINE: usize = 256;

/// One status broadcast.
#[derive(Clone, Debug, PartialEq)]
struct Broadcast {
    model: String,
    firmware: u32,
    closed_deg: f64,
    open_deg: f64,
    current_deg: f64,
    brightness: u32,
    /// Heater level 0 to 3, when the reported power is one of the four levels.
    heater: Option<u8>,
}

/// `WandererCover<model>A<fw>A<closed>A<open>A<current>A<volt>A<brightness>A<heater>A[<asiair>A]`.
fn parse(line: &str) -> Option<Broadcast> {
    // A port opened mid-broadcast yields a truncated message followed by a complete one.
    let start = line.rfind("WandererCover")?;
    let mut fields: Vec<&str> = line[start + "WandererCover".len()..].split('A').collect();
    // What follows the last separator is not a complete field.
    fields.pop();
    let [
        model,
        firmware,
        closed,
        open,
        current,
        voltage,
        brightness,
        heater,
        ..,
    ] = fields[..]
    else {
        return None;
    };
    let number = |text: &str| text.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    number(voltage)?;
    Some(Broadcast {
        model: model.to_owned(),
        firmware: firmware.parse().ok()?,
        closed_deg: number(closed)?,
        open_deg: number(open)?,
        current_deg: number(current)?,
        brightness: brightness.parse().ok()?,
        heater: match heater.parse::<u32>().ok()? {
            0 => Some(0),
            50 => Some(1),
            100 => Some(2),
            150 => Some(3),
            _ => None,
        },
    })
}

/// A commanded cover move.
struct Motion {
    open: bool,
    since: Instant,
    off_end_since: Option<Instant>,
}

#[derive(Default)]
struct State {
    seen: Option<(Broadcast, Instant)>,
    heater: u8,
    buffer: Vec<u8>,
    motion: Option<Motion>,
    /// No broadcast since the last move command.
    silent_since_command: bool,
    last_brightness: u32,
}

impl State {
    fn receive(&mut self, data: &[u8], now: Instant) {
        self.buffer.extend_from_slice(data);
        while let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let Some(broadcast) = parse(&String::from_utf8_lossy(&line)) else {
                continue;
            };
            if let Some(heater) = broadcast.heater {
                self.heater = heater;
            }
            if self
                .motion
                .as_ref()
                .is_none_or(|m| now.duration_since(m.since) > MOVING_GRACE)
            {
                self.silent_since_command = false;
            }
            self.seen = Some((broadcast, now));
        }
        if self.buffer.len() > MAX_LINE {
            self.buffer.clear();
        }
    }

    /// The end the cover stands at, or `None` between the two.
    fn end(&self) -> Option<CoverState> {
        let (b, _) = self.seen.as_ref()?;
        // The open angle may be below the closed one, so compare along the opening direction.
        let direction = if b.open_deg >= b.closed_deg {
            1.0
        } else {
            -1.0
        };
        if (b.current_deg - b.closed_deg) * direction <= 1.0 {
            Some(CoverState::Closed)
        } else if (b.open_deg - b.current_deg) * direction <= 1.0 {
            Some(CoverState::Open)
        } else {
            None
        }
    }

    fn cover(&mut self, now: Instant) -> CoverState {
        let end = self.end();
        let moving = self.silent_since_command;
        let Some(motion) = self.motion.as_mut() else {
            return if moving {
                CoverState::Moving
            } else {
                end.unwrap_or(CoverState::Unknown)
            };
        };
        let elapsed = now.duration_since(motion.since);
        let (target, leaving) = if motion.open {
            (CoverState::Open, CoverState::Closed)
        } else {
            (CoverState::Closed, CoverState::Open)
        };
        let outcome = if moving {
            motion.off_end_since = None;
            None
        } else if end == Some(target) {
            Some(target)
        } else if end == Some(leaving) {
            // A broadcast from before the move may arrive late.
            motion.off_end_since = None;
            (elapsed > START_GRACE).then_some(leaving)
        } else {
            let since = *motion.off_end_since.get_or_insert(now);
            (now.duration_since(since) >= STOP_CONFIRM).then_some(CoverState::Unknown)
        };
        let outcome = outcome.or_else(|| (elapsed > MOVE_TIMEOUT).then_some(CoverState::Unknown));
        match outcome {
            Some(state) => {
                self.motion = None;
                self.silent_since_command = false;
                state
            }
            None => CoverState::Moving,
        }
    }

    fn status(&mut self, now: Instant) -> DeviceResult<FlatDeviceStatus> {
        let cover = self.cover(now);
        let Some((broadcast, at)) = self.seen.as_ref() else {
            return Err(DeviceError::not_connected());
        };
        if cover != CoverState::Moving && now.duration_since(*at) > SILENCE {
            return Err(DeviceError::new(
                ErrorKind::Timeout,
                "the Wanderer cover sends no status",
            ));
        }
        Ok(FlatDeviceStatus {
            cover: Some(cover),
            calibrator: Some(if broadcast.brightness > 0 {
                CalibratorState::Ready
            } else {
                CalibratorState::Off
            }),
            brightness: Some(broadcast.brightness),
        })
    }
}

struct Session {
    port: String,
    open: Opener,
    registry: Registry,
    link: Option<Box<dyn SerialLink>>,
    token: Option<std::sync::Arc<Resident>>,
    lost: bool,
    state: State,
}

impl Session {
    fn close(&mut self) {
        self.link = None;
        self.token = None;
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

    /// Collect what the device has sent.
    fn pump(&mut self, now: Instant) -> DeviceResult<()> {
        match self.link()?.read_available() {
            Ok(data) => {
                self.state.receive(&data, now);
                Ok(())
            }
            Err(_) => Err(self.lose()),
        }
    }

    fn send(&mut self, command: &str) -> DeviceResult<()> {
        std::thread::sleep(WRITE_GAP);
        // Anything received before the command belongs to the old state.
        self.pump(Instant::now())?;
        if self.link()?.write_all(command.as_bytes()).is_err() {
            return Err(self.lose());
        }
        Ok(())
    }

    fn require_standing(&mut self) -> DeviceResult<()> {
        let now = Instant::now();
        self.pump(now)?;
        if self.state.cover(now) == CoverState::Moving {
            return Err(DeviceError::busy("the cover is moving"));
        }
        Ok(())
    }

    fn connect(&mut self) -> DeviceResult<(u32, String)> {
        self.close();
        self.lost = false;
        self.state = State::default();
        let slot = self.registry.port(&self.port);
        let mut slot = slot.lock();
        slot.require_free(&self.port)?;
        let mut link = (self.open)(&self.port, BAUD, TIMEOUT)?;
        let found = handshake(link.as_mut()).ok_or_else(|| {
            DeviceError::new(
                ErrorKind::Driver,
                format!("no Wanderer cover answers on {}", self.port),
            )
        })?;
        let info = (found.firmware, found.model.clone());
        self.state.heater = found.heater.unwrap_or_default();
        self.state.seen = Some((found, Instant::now()));
        self.link = Some(link);
        let token = std::sync::Arc::new(Resident::WandererCover);
        slot.user = std::sync::Arc::downgrade(&token);
        self.token = Some(token);
        Ok(info)
    }

    fn move_cover(&mut self, open: bool) -> DeviceResult<()> {
        self.send(if open { "1001" } else { "1000" })?;
        self.state.silent_since_command = true;
        self.state.motion = Some(Motion {
            open,
            since: Instant::now(),
            off_end_since: None,
        });
        Ok(())
    }

    fn light(&mut self, brightness: u32) -> DeviceResult<()> {
        self.require_standing()?;
        if brightness == 0 {
            self.send("9999\n")?;
        } else {
            self.send(&format!("{brightness}\n"))?;
        }
        if let Some((seen, _)) = self.state.seen.as_mut() {
            seen.brightness = brightness;
        }
        Ok(())
    }

    fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.pump(Instant::now())?;
        let (seen, _) = self
            .state
            .seen
            .as_ref()
            .ok_or_else(DeviceError::not_connected)?;
        let property = |name: &str, label: &str, ty, value: Value, max: f64, unit: Option<&str>| {
            DeviceProperty {
                name: name.into(),
                label: label.into(),
                ty,
                value,
                writable: true,
                min: Some(0.0),
                max: Some(max),
                step: None,
                choices: None,
                unit: unit.map(str::to_owned),
            }
        };
        Ok(vec![
            property(
                "heaterPower",
                "Heater level",
                PropertyType::Integer,
                json!(self.state.heater),
                3.0,
                None,
            ),
            property(
                "openPositionAngle",
                "Open position",
                PropertyType::Number,
                json!(seen.open_deg),
                359.9,
                Some("°"),
            ),
            property(
                "closePositionAngle",
                "Closed position",
                PropertyType::Number,
                json!(seen.closed_deg),
                299.99,
                Some("°"),
            ),
        ])
    }

    fn set_properties(&mut self, values: &Map<String, Value>) -> DeviceResult<()> {
        // Validate everything before sending anything.
        let mut commands = Vec::new();
        for (name, value) in values {
            let number = value.as_f64().filter(|v| v.is_finite());
            let invalid = || DeviceError::invalid(format!("invalid value for {name}"));
            let command = match name.as_str() {
                "heaterPower" => match value.as_u64() {
                    Some(level @ 0..=3) => format!("{}\n", 2000 + 50 * level),
                    _ => return Err(invalid()),
                },
                "openPositionAngle" => {
                    let angle = number
                        .filter(|v| (0.0..=359.9).contains(v))
                        .ok_or_else(invalid)?;
                    format!("{}\n", 40_000 + hundredths(angle))
                }
                // From 300 degrees on the number would be read as an open position.
                "closePositionAngle" => {
                    let angle = number
                        .filter(|v| *v >= 0.0 && hundredths(*v) <= 29_999)
                        .ok_or_else(invalid)?;
                    format!("{}\n", 10_000 + hundredths(angle))
                }
                _ => return Err(DeviceError::invalid(format!("unknown property {name}"))),
            };
            commands.push((name.as_str(), command, number.unwrap_or_default()));
        }
        self.require_standing()?;
        for (name, command, number) in commands {
            self.send(&command)?;
            match (name, self.state.seen.as_mut()) {
                ("openPositionAngle", Some((seen, _))) => seen.open_deg = number,
                ("closePositionAngle", Some((seen, _))) => seen.closed_deg = number,
                _ => self.state.heater = level(&command),
            }
        }
        Ok(())
    }
}

/// Heater level of a heater command.
fn level(command: &str) -> u8 {
    match command {
        "2050\n" => 1,
        "2100\n" => 2,
        "2150\n" => 3,
        _ => 0,
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "angles are validated to be below 360 degrees"
)]
fn hundredths(angle: f64) -> i64 {
    (angle * 100.0).round() as i64
}

/// Wake the device and wait for a status broadcast.
fn handshake(link: &mut dyn SerialLink) -> Option<Broadcast> {
    std::thread::sleep(WRITE_GAP);
    link.write_all(b"\n").ok()?;
    let start = Instant::now();
    while start.elapsed() < HANDSHAKE {
        match link.read_line() {
            Ok(line) => {
                if let Some(found) = parse(&line) {
                    return Some(found);
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::InvalidData
                ) =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
    None
}

/// Whether a Wanderer cover is on `port`.
pub(crate) fn probe(open: &Opener, port: &str) -> bool {
    open(port, BAUD, TIMEOUT).is_ok_and(|mut link| handshake(link.as_mut()).is_some())
}

/// Flat device driver of the Wanderer cover.
pub struct WandererCover {
    thread: DeviceThread<Session>,
    connected: bool,
}

impl WandererCover {
    pub(crate) fn new(port: &str, open: Opener, registry: Registry) -> DeviceResult<Self> {
        let port = port.to_owned();
        let thread = DeviceThread::spawn_pumped(
            "wanderer-cover",
            PUMP,
            move || {
                Ok(Session {
                    port,
                    open,
                    registry,
                    link: None,
                    token: None,
                    lost: false,
                    state: State::default(),
                })
            },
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

impl FlatDeviceDriver for WandererCover {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (firmware, model) = self.thread.call(Session::connect).await?;
        tracing::info!(firmware, %model, "Wanderer cover connected");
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

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<FlatDeviceCaps>> + Send {
        std::future::ready(if self.connected {
            Ok(FlatDeviceCaps {
                can_set_cover: true,
                can_halt_cover: false,
                can_set_light: true,
                max_brightness: Some(MAX_BRIGHTNESS),
            })
        } else {
            Err(DeviceError::not_connected())
        })
    }

    async fn status(&mut self) -> DeviceResult<FlatDeviceStatus> {
        self.thread
            .call(|session| {
                let now = Instant::now();
                session.pump(now)?;
                session.state.status(now)
            })
            .await
    }

    async fn open_cover(&mut self) -> DeviceResult<()> {
        self.thread.call(|session| session.move_cover(true)).await
    }

    async fn close_cover(&mut self) -> DeviceResult<()> {
        self.thread.call(|session| session.move_cover(false)).await
    }

    async fn set_light(&mut self, on: bool) -> DeviceResult<()> {
        self.thread
            .call(move |session| {
                let last = session.state.last_brightness;
                let on_value = if last == 0 { MAX_BRIGHTNESS } else { last };
                session.light(if on { on_value } else { 0 })
            })
            .await
    }

    async fn set_brightness(&mut self, brightness: u32) -> DeviceResult<()> {
        self.thread
            .call(move |session| {
                let brightness = brightness.min(MAX_BRIGHTNESS);
                session.light(brightness)?;
                session.state.last_brightness = brightness;
                Ok(())
            })
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.thread.call(Session::properties).await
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

    const CLOSED: &str = "WandererCoverV4A20250101A10.00A280.00A10.20A12.1A0A0A\n";
    const OPEN: &str = "WandererCoverV4A20250101A10.00A280.00A279.60A12.1A100A50A0A\n";
    const HALF: &str = "WandererCoverV4A20250101A10.00A280.00A150.00A12.1A0A0A\n";

    fn device() -> Mock {
        Mock::new(|command| (command == "\n").then(|| format!("junk{CLOSED}")))
    }

    fn driver(mock: &Mock) -> WandererCover {
        WandererCover::new("COM5", mock.opener(), Registry::default()).unwrap()
    }

    #[test]
    fn parses_broadcasts() {
        let b = parse(OPEN).unwrap();
        assert_eq!(b.model, "V4");
        assert_eq!(b.firmware, 20_250_101);
        assert_eq!(b.brightness, 100);
        assert_eq!(b.heater, Some(1));
        // Older firmware without the ASIAIR field, and a truncated line before a full one.
        let old = "WandererCoverV4A1A0A270A0A12A0A150A";
        assert_eq!(parse(old).unwrap().heater, Some(3));
        assert!(parse(&format!("WandererCoverV4A20{CLOSED}")).is_some());
        assert!(parse("WandererCoverV4A1A0A270A0A12A0A150").is_none());
        assert!(parse("WandererRotatorLiteA1A0A0A0A").is_none());
    }

    #[test]
    fn move_waits_for_the_end() {
        let t0 = Instant::now();
        let after = |ms| t0 + Duration::from_millis(ms);
        let mut state = State::default();
        state.receive(CLOSED.as_bytes(), t0);
        state.motion = Some(Motion {
            open: true,
            since: t0,
            off_end_since: None,
        });
        state.silent_since_command = true;
        // A broadcast sent before the move does not clear "moving".
        state.receive(CLOSED.as_bytes(), after(100));
        assert_eq!(state.cover(after(100)), CoverState::Moving);
        // The old end after the grace is still not a failure within 30 s.
        state.receive(CLOSED.as_bytes(), after(1000));
        assert_eq!(state.cover(after(1000)), CoverState::Moving);
        // "Neither end" counts only after 5 s.
        state.receive(HALF.as_bytes(), after(17_000));
        assert_eq!(state.cover(after(17_000)), CoverState::Moving);
        state.receive(OPEN.as_bytes(), after(18_000));
        assert_eq!(state.cover(after(18_000)), CoverState::Open);
        assert!(state.motion.is_none());
    }

    #[test]
    fn stopped_and_timed_out_moves_end() {
        let t0 = Instant::now();
        let secs = |s| t0 + Duration::from_secs(s);
        let start = |line: &str| {
            let mut state = State::default();
            state.receive(line.as_bytes(), t0);
            state.motion = Some(Motion {
                open: true,
                since: t0,
                off_end_since: None,
            });
            state.silent_since_command = true;
            state
        };
        let mut stopped = start(CLOSED);
        stopped.receive(HALF.as_bytes(), secs(3));
        assert_eq!(stopped.cover(secs(3)), CoverState::Moving);
        assert_eq!(stopped.cover(secs(9)), CoverState::Unknown);
        let mut unmoved = start(CLOSED);
        unmoved.receive(CLOSED.as_bytes(), secs(31));
        assert_eq!(unmoved.cover(secs(31)), CoverState::Closed);
        let mut silent = start(CLOSED);
        assert_eq!(silent.cover(secs(59)), CoverState::Moving);
        assert_eq!(silent.cover(secs(61)), CoverState::Unknown);
        // A silent standing cover is an error, not a stale state.
        assert_eq!(
            silent.status(secs(61)).unwrap_err().kind,
            ErrorKind::Timeout
        );
    }

    #[tokio::test]
    async fn connects_moves_and_lights() {
        let mock = device();
        let mut cover = driver(&mock);
        cover.connect().await.unwrap();
        assert_eq!(mock.bauds(), [19_200]);
        let status = cover.status().await.unwrap();
        assert_eq!(status.cover, Some(CoverState::Closed));
        assert_eq!(status.calibrator, Some(CalibratorState::Off));
        mock.clear_writes();
        cover.set_light(true).await.unwrap();
        cover.set_brightness(40).await.unwrap();
        cover.set_light(false).await.unwrap();
        cover.set_light(true).await.unwrap();
        assert_eq!(mock.writes(), ["255\n", "40\n", "9999\n", "40\n"]);
        assert_eq!(cover.status().await.unwrap().brightness, Some(40));
        mock.clear_writes();
        cover.open_cover().await.unwrap();
        assert_eq!(
            cover.status().await.unwrap().cover,
            Some(CoverState::Moving)
        );
        assert_eq!(
            cover.set_brightness(1).await.unwrap_err().kind,
            ErrorKind::Busy
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        mock.feed(OPEN);
        assert_eq!(cover.status().await.unwrap().cover, Some(CoverState::Open));
        cover.close_cover().await.unwrap();
        assert_eq!(mock.writes(), ["1001", "1000"]);
    }

    #[tokio::test]
    async fn writes_properties() {
        let mock = device();
        let mut cover = driver(&mock);
        cover.connect().await.unwrap();
        mock.clear_writes();
        let values = json!({"heaterPower": 2, "openPositionAngle": 270.5});
        cover
            .set_properties(values.as_object().unwrap().clone())
            .await
            .unwrap();
        assert_eq!(mock.writes(), ["2100\n", "67050\n"]);
        let bad = json!({"closePositionAngle": 300.0});
        let error = cover.set_properties(bad.as_object().unwrap().clone()).await;
        assert_eq!(error.unwrap_err().kind, ErrorKind::InvalidArgument);
        let properties = cover.properties().await.unwrap();
        assert_eq!(properties[0].value, json!(2));
        assert_eq!(properties[1].value, json!(270.5));
    }

    #[tokio::test]
    async fn wrong_device_and_unplugging() {
        let mock = Mock::new(|_| Some("something else\n".into()));
        let mut cover = driver(&mock);
        assert_eq!(cover.connect().await.unwrap_err().kind, ErrorKind::Driver);
        assert_eq!(mock.closed(), 1);
        let mock = device();
        let mut cover = driver(&mock);
        cover.connect().await.unwrap();
        mock.unplug();
        assert_eq!(
            cover.status().await.unwrap_err().kind,
            ErrorKind::Disconnected
        );
        assert_eq!(mock.closed(), 1);
    }
}
