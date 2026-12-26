// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyFocuser/NitecrawlerFocuser.cs
// Ported-From: https://github.com/nitr57/NitecrawlerSDK@9d4b14fa2911233d944f2d538a781eb8539a39d4 NitecrawlerSDK.cpp
// Ported-From: https://github.com/nitr57/NitecrawlerSDK@9d4b14fa2911233d944f2d538a781eb8539a39d4 NitecrawlerDevice.h

//! The focuser of a Nitecrawler.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{DeviceThread, FocuserCaps, FocuserDriver, FocuserStatus};
use parking_lot::Mutex;

use crate::nitecrawler::{self, Bus, FOCUSER};
use crate::port::{Opener, Registry};

/// Travel of the vendor library. The protocol has no query for it.
const MAX_STEP: i32 = 94_580;
const STEP_SIZE_UM: f64 = 0.2667;
/// Longest time without progress towards the target.
const STALL: Duration = Duration::from_secs(180);
/// A move that ended short of its target is sent again after this long.
const RESEND: Duration = Duration::from_secs(1);
/// Time the motor gets to start before it is polled.
const START: Duration = Duration::from_millis(100);

struct Move {
    target: i64,
    last_position: i64,
    progressed: Instant,
    sent: Instant,
}

struct Session {
    port: String,
    open: Opener,
    registry: Registry,
    bus: Option<Arc<Mutex<Bus>>>,
    motion: Option<Move>,
    last: Option<FocuserStatus>,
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

    /// Open and read; returns model, firmware and whether a temperature was read.
    fn connect(&mut self) -> DeviceResult<(String, String, bool)> {
        self.bus = None;
        self.motion = None;
        self.last = None;
        let bus = nitecrawler::connect(&self.port, &self.open, &self.registry)?;
        let (model, firmware) = {
            let bus = bus.lock();
            (bus.model.clone(), bus.firmware.clone())
        };
        self.bus = Some(bus);
        let status = self.read(Instant::now())?;
        Ok((model, firmware, status.temperature_c.is_some()))
    }

    fn measure(&mut self) -> DeviceResult<(i64, bool, Option<f64>)> {
        self.with_bus(|bus| {
            Ok((
                bus.position(FOCUSER)?,
                bus.moving(FOCUSER)?,
                bus.temperature()?,
            ))
        })
    }

    /// Current status. A move counts as running until the target is reached; one that ended
    /// short is sent again while it makes progress.
    fn read(&mut self, now: Instant) -> DeviceResult<FocuserStatus> {
        let (position, mut moving, temperature) = match self.measure() {
            Ok(measured) => measured,
            // A single missed reply under USB load is not a failure.
            Err(error) if error.kind == ErrorKind::Timeout => {
                return self.last.clone().ok_or(error);
            }
            Err(error) => return Err(error),
        };
        let mut resend = None;
        if let Some(motion) = self.motion.as_mut() {
            if position != motion.last_position {
                motion.last_position = position;
                motion.progressed = now;
            }
            if !moving && position == motion.target {
                self.motion = None;
            } else if now.duration_since(motion.progressed) >= STALL {
                let message = format!("the focuser is stuck at position {position}");
                self.motion = None;
                self.with_bus(|bus| bus.halt(FOCUSER))?;
                return Err(DeviceError::new(ErrorKind::Timeout, message));
            } else if !moving {
                if now.duration_since(motion.sent) >= RESEND {
                    motion.sent = now;
                    resend = Some(motion.target);
                }
                moving = true;
            }
        }
        if let Some(target) = resend {
            self.with_bus(|bus| bus.move_to(FOCUSER, target))?;
        }
        let status = FocuserStatus {
            position: i32::try_from(position).map_err(|_| {
                DeviceError::new(ErrorKind::Driver, "focuser position out of range")
            })?,
            moving,
            temperature_c: temperature,
            temperature_compensation: false,
        };
        self.last = Some(status.clone());
        Ok(status)
    }

    fn start(&mut self, target: i32) -> DeviceResult<()> {
        if !(0..=MAX_STEP).contains(&target) {
            return Err(DeviceError::invalid(format!(
                "position {target} outside 0..={MAX_STEP}"
            )));
        }
        let target = i64::from(target);
        let position = self.with_bus(|bus| {
            let position = bus.position(FOCUSER)?;
            bus.move_to(FOCUSER, target)?;
            Ok(position)
        })?;
        let now = Instant::now();
        self.motion = Some(Move {
            target,
            last_position: position,
            progressed: now,
            sent: now,
        });
        std::thread::sleep(START);
        Ok(())
    }

    fn halt(&mut self) -> DeviceResult<()> {
        // Forget the target first: a status read must not send the move again.
        self.motion = None;
        self.with_bus(|bus| bus.halt(FOCUSER))
    }
}

/// Focuser driver of the Nitecrawler.
pub struct NitecrawlerFocuser {
    thread: DeviceThread<Session>,
    caps: Option<FocuserCaps>,
}

impl NitecrawlerFocuser {
    pub(crate) fn new(port: &str, open: Opener, registry: Registry) -> DeviceResult<Self> {
        let port = port.to_owned();
        let thread = DeviceThread::spawn("nitecrawler-focuser", move || {
            Ok(Session {
                port,
                open,
                registry,
                bus: None,
                motion: None,
                last: None,
            })
        })?;
        Ok(Self { thread, caps: None })
    }
}

impl FocuserDriver for NitecrawlerFocuser {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (model, firmware, has_temperature) = self.thread.call(Session::connect).await?;
        tracing::info!(%model, %firmware, "Nitecrawler focuser connected");
        self.caps = Some(FocuserCaps {
            absolute: true,
            max_step: MAX_STEP,
            max_increment: MAX_STEP,
            step_size_um: Some(STEP_SIZE_UM),
            has_temperature,
            can_temperature_compensate: false,
        });
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.caps = None;
        self.thread
            .call(|session| {
                session.bus = None;
                Ok(())
            })
            .await
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<FocuserCaps>> + Send {
        std::future::ready(self.caps.clone().ok_or_else(DeviceError::not_connected))
    }

    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        self.thread
            .call(|session| session.read(Instant::now()))
            .await
    }

    async fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        self.thread
            .call(move |session| session.start(position))
            .await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.thread.call(Session::halt).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nitecrawler::fake::{arrive, device};

    fn session(open: Opener) -> Session {
        let mut session = Session {
            port: "COM5".into(),
            open,
            registry: Registry::default(),
            bus: None,
            motion: None,
            last: None,
        };
        session.connect().unwrap();
        session
    }

    #[test]
    fn a_short_move_is_sent_again_until_stuck() {
        let (mock, motors) = device();
        let mut session = session(mock.opener());
        session.start(1000).unwrap();
        motors.lock().moving[0] = false;
        mock.clear_writes();
        let now = Instant::now();
        assert!(session.read(now).unwrap().moving);
        assert!(!mock.writes().contains(&"1SM 0#".to_owned()));
        assert!(session.read(now + RESEND).unwrap().moving);
        assert!(mock.writes().contains(&"1SM 0#".to_owned()));
        let error = session.read(now + STALL * 2).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Timeout);
        assert!(mock.writes().contains(&"1SQ#".to_owned()));
    }

    #[test]
    fn arrival_halt_and_limits() {
        let (mock, motors) = device();
        let mut session = session(mock.opener());
        assert_eq!(
            session.start(MAX_STEP + 1).unwrap_err().kind,
            ErrorKind::InvalidArgument
        );
        session.start(500).unwrap();
        assert!(session.read(Instant::now()).unwrap().moving);
        arrive(&motors, 0);
        let status = session.read(Instant::now()).unwrap();
        assert_eq!((status.position, status.moving), (500, false));
        assert_eq!(status.temperature_c, Some(-5.5));
        session.start(900).unwrap();
        session.halt().unwrap();
        mock.clear_writes();
        assert!(!session.read(Instant::now() + RESEND).unwrap().moving);
        assert!(!mock.writes().contains(&"1SM 0#".to_owned()));
    }

    #[tokio::test]
    async fn driver_reports_unplugging() {
        let (mock, _) = device();
        let mut focuser =
            NitecrawlerFocuser::new("COM5", mock.opener(), Registry::default()).unwrap();
        focuser.connect().await.unwrap();
        assert!(focuser.capabilities().await.unwrap().has_temperature);
        mock.unplug();
        let error = focuser.status().await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected);
    }
}
