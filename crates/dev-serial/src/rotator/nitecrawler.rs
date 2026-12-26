// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyRotator/NitecrawlerRotator.cs
// Ported-From: https://github.com/nitr57/NitecrawlerSDK@9d4b14fa2911233d944f2d538a781eb8539a39d4 NitecrawlerSDK.cpp
// Ported-From: https://github.com/nitr57/NitecrawlerSDK@9d4b14fa2911233d944f2d538a781eb8539a39d4 NitecrawlerProtocol.cpp

//! The rotator of a Nitecrawler. Reversing is done here, as in the vendor library.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{DeviceThread, RotatorCaps, RotatorDriver, RotatorStatus};
use parking_lot::Mutex;

use super::{CAPS, normalize};
use crate::nitecrawler::{self, Bus, ROTATOR};
use crate::port::{Opener, Registry};

/// A rotator that reports a move without changing its position this long is blocked.
const STALL: Duration = Duration::from_secs(180);
/// Time the motor gets to start before it is polled.
const START: Duration = Duration::from_millis(100);

#[expect(clippy::cast_precision_loss, reason = "steps are far below 2^52")]
fn real(value: i64) -> f64 {
    value as f64
}

fn angle_from_steps(position: i64, per_revolution: i64, reverse: bool) -> f64 {
    let position = if reverse { -position } else { position };
    normalize(real(position) / real(per_revolution) * 360.0)
}

/// The step position for `angle` on the shorter way from `current`.
fn steps_from_angle(current: i64, per_revolution: i64, angle: f64, reverse: bool) -> i64 {
    let angle = if reverse { -angle } else { angle };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "angles are below one revolution"
    )]
    let target = (angle / 360.0 * real(per_revolution)) as i64;
    let half = per_revolution / 2;
    let mut delta = (target - current).rem_euclid(per_revolution);
    if delta > half {
        delta -= per_revolution;
    }
    current + delta
}

struct Move {
    /// Mechanical target.
    target: f64,
    last_position: i64,
    progressed: Instant,
}

struct Session {
    port: String,
    open: Opener,
    registry: Registry,
    bus: Option<Arc<Mutex<Bus>>>,
    reverse: bool,
    /// Logical minus mechanical angle, set by sync.
    offset: f64,
    motion: Option<Move>,
    last: Option<RotatorStatus>,
}

impl Session {
    fn with_bus<R>(&mut self, f: impl FnOnce(&mut Bus) -> DeviceResult<R>) -> DeviceResult<R> {
        let bus = self.bus.as_ref().ok_or_else(DeviceError::not_connected)?;
        let result = f(&mut bus.lock());
        if result
            .as_ref()
            .is_err_and(|error| error.kind == ErrorKind::Disconnected)
        {
            self.bus = None;
            self.motion = None;
        }
        result
    }

    fn connect(&mut self) -> DeviceResult<(String, String)> {
        self.bus = None;
        self.motion = None;
        self.last = None;
        let bus = nitecrawler::connect(&self.port, &self.open, &self.registry)?;
        let info = {
            let bus = bus.lock();
            (bus.model.clone(), bus.firmware.clone())
        };
        self.bus = Some(bus);
        self.read(Instant::now())?;
        Ok(info)
    }

    /// Current mechanical angle, step position and moving flag.
    fn measure(&mut self) -> DeviceResult<(f64, i64, bool)> {
        let reverse = self.reverse;
        self.with_bus(|bus| {
            let position = bus.position(ROTATOR)?;
            let moving = bus.moving(ROTATOR)?;
            let angle = angle_from_steps(position, bus.steps_per_revolution, reverse);
            Ok((angle, position, moving))
        })
    }

    fn read(&mut self, now: Instant) -> DeviceResult<RotatorStatus> {
        let (angle, position, moving) = match self.measure() {
            Ok(measured) => measured,
            // A single missed reply under USB load is not a failure.
            Err(error) if error.kind == ErrorKind::Timeout => {
                return self.last.clone().ok_or(error);
            }
            Err(error) => return Err(error),
        };
        if let Some(motion) = self.motion.as_mut() {
            if !moving {
                self.motion = None;
            } else if position != motion.last_position {
                motion.last_position = position;
                motion.progressed = now;
            } else if now.duration_since(motion.progressed) >= STALL {
                self.motion = None;
                self.with_bus(|bus| bus.halt(ROTATOR))?;
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "the rotator reported moving without getting anywhere",
                ));
            }
        }
        let status = RotatorStatus {
            position_deg: normalize(angle + self.offset),
            mechanical_position_deg: Some(angle),
            target_position_deg: self
                .motion
                .as_ref()
                .map(|m| normalize(m.target + self.offset)),
            moving,
            reversed: Some(self.reverse),
        };
        self.last = Some(status.clone());
        Ok(status)
    }

    fn require_standing(&mut self) -> DeviceResult<(f64, i64)> {
        let (angle, position, moving) = self.measure()?;
        if moving {
            return Err(DeviceError::busy("the rotator is moving"));
        }
        Ok((angle, position))
    }

    fn start(&mut self, mechanical: f64) -> DeviceResult<()> {
        let (_, position) = self.require_standing()?;
        let reverse = self.reverse;
        self.with_bus(|bus| {
            let target = steps_from_angle(position, bus.steps_per_revolution, mechanical, reverse);
            bus.move_to(ROTATOR, target)
        })?;
        self.motion = Some(Move {
            target: mechanical,
            last_position: position,
            progressed: Instant::now(),
        });
        std::thread::sleep(START);
        Ok(())
    }

    fn halt(&mut self) -> DeviceResult<()> {
        self.with_bus(|bus| bus.halt(ROTATOR))?;
        self.motion = None;
        Ok(())
    }
}

/// Rotator driver of the Nitecrawler.
pub struct NitecrawlerRotator {
    thread: DeviceThread<Session>,
    connected: bool,
}

impl NitecrawlerRotator {
    pub(crate) fn new(port: &str, open: Opener, registry: Registry) -> DeviceResult<Self> {
        let port = port.to_owned();
        let thread = DeviceThread::spawn("nitecrawler-rotator", move || {
            Ok(Session {
                port,
                open,
                registry,
                bus: None,
                reverse: false,
                offset: 0.0,
                motion: None,
                last: None,
            })
        })?;
        Ok(Self {
            thread,
            connected: false,
        })
    }
}

impl RotatorDriver for NitecrawlerRotator {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (model, firmware) = self.thread.call(Session::connect).await?;
        tracing::info!(%model, %firmware, "Nitecrawler rotator connected");
        self.connected = true;
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.connected = false;
        self.thread
            .call(|session| {
                session.bus = None;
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
        self.thread
            .call(|session| session.read(Instant::now()))
            .await
    }

    async fn move_to(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.thread
            .call(move |session| session.start(normalize(angle_deg - session.offset)))
            .await
    }

    async fn move_mechanical(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.thread
            .call(move |session| session.start(angle_deg))
            .await
    }

    async fn sync(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.thread
            .call(move |session| {
                let (mechanical, _) = session.require_standing()?;
                session.offset = angle_deg - mechanical;
                Ok(())
            })
            .await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.thread.call(Session::halt).await
    }

    async fn set_reverse(&mut self, reversed: bool) -> DeviceResult<()> {
        self.thread
            .call(move |session| {
                session.require_standing()?;
                session.reverse = reversed;
                Ok(())
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nitecrawler::fake::{arrive, device};

    #[test]
    fn shortest_way_in_steps() {
        assert_eq!(steps_from_angle(0, 360_000, 90.0, false), 90_000);
        assert_eq!(steps_from_angle(0, 360_000, 270.0, false), -90_000);
        assert_eq!(steps_from_angle(720_000, 360_000, 10.0, false), 730_000);
        assert_eq!(steps_from_angle(0, 360_000, 90.0, true), -90_000);
        assert!((angle_from_steps(-90_000, 360_000, false) - 270.0).abs() < 1e-9);
    }

    #[tokio::test]
    async fn moves_syncs_and_halts() {
        let (mock, motors) = device();
        let mut rotator =
            NitecrawlerRotator::new("COM5", mock.opener(), Registry::default()).unwrap();
        rotator.connect().await.unwrap();
        rotator.sync(30.0).await.unwrap();
        mock.clear_writes();
        rotator.move_to(120.0).await.unwrap();
        assert!(mock.writes().contains(&"2SN 111020#".to_owned()));
        assert!(mock.writes().contains(&"2SM 0#".to_owned()));
        assert!(rotator.status().await.unwrap().moving);
        arrive(&motors, 1);
        let status = rotator.status().await.unwrap();
        assert!(!status.moving);
        assert!((status.position_deg - 120.0).abs() < 1e-9);
        rotator.move_mechanical(0.0).await.unwrap();
        rotator.halt().await.unwrap();
        assert!(!rotator.status().await.unwrap().moving);
        rotator.disconnect().await.unwrap();
        assert_eq!(mock.closed(), 1);
    }

    #[test]
    fn a_stalled_move_is_stopped() {
        let (mock, _) = device();
        let mut session = Session {
            port: "COM5".into(),
            open: mock.opener(),
            registry: Registry::default(),
            bus: None,
            reverse: false,
            offset: 0.0,
            motion: None,
            last: None,
        };
        session.connect().unwrap();
        session.start(90.0).unwrap();
        mock.clear_writes();
        let error = session.read(Instant::now() + STALL).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Timeout);
        assert!(mock.writes().contains(&"2SQ#".to_owned()));
        mock.unplug();
        let error = session.read(Instant::now()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected);
    }
}
