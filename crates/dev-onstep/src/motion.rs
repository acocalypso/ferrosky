// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyTelescope/OnStepXTelescope.cs

//! What a goto, park or home search is waiting for, judged from one status reading at a time.
//!
//! PI.N.S. waits inside its slew, park and home calls. Here the actor polls the status, and a
//! stop must get through between two polls, so the waits are states.

use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::units::Angle;

use crate::status::{GeneralError, ParkState, Status};

/// How far from its target a finished goto may end: well above the 1 s resolution of the
/// position and the refraction near the horizon.
const ARRIVAL_TOLERANCE_DEG: f64 = 1.0;
/// Change below which the mount stands still while homing.
const STANDSTILL_DEG: f64 = 1.0 / 60.0;

/// The waits of the driver; tests shorten them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    /// First byte of a reply.
    pub(crate) reply: Duration,
    /// The controller rejects a goto right after tracking was switched on as below the horizon.
    pub(crate) tracking_settle: Duration,
    /// A motion must show by then.
    pub(crate) motion_start: Duration,
    /// A stopped goto or move may brake this long before a park or home gives up.
    pub(crate) stop: Duration,
    /// A motion must have ended by then.
    pub(crate) motion: Duration,
    /// How long the mount stands still before homing without a homing flag counts as done.
    pub(crate) home_standstill: Duration,
    /// Consecutive unreadable states over at least this long mean a lost connection.
    pub(crate) lost: Duration,
    /// Pause before a refused connection is tried again.
    pub(crate) reopen: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            reply: crate::transport::FIRST_BYTE_TIMEOUT,
            tracking_settle: Duration::from_secs(1),
            motion_start: Duration::from_secs(10),
            stop: Duration::from_secs(15),
            motion: Duration::from_mins(10),
            home_standstill: Duration::from_secs(3),
            lost: Duration::from_secs(2),
            reopen: Duration::from_millis(500),
        }
    }
}

/// One consistent read of the controller: the flags first, then the position.
#[derive(Clone, Debug)]
pub(crate) struct Reading {
    pub(crate) status: Status,
    /// Hours.
    pub(crate) ra: f64,
    /// Degrees.
    pub(crate) dec: f64,
    /// Degrees.
    pub(crate) alt: f64,
    /// Degrees.
    pub(crate) az: f64,
    /// Hours.
    pub(crate) sidereal_time: f64,
    pub(crate) started: Instant,
    pub(crate) at: Instant,
}

impl Reading {
    fn moved_since(&self, before: &Self) -> bool {
        let az = Angle::from_deg(self.az - before.az).wrap_pm180().deg();
        (self.alt - before.alt).abs() > STANDSTILL_DEG || az.abs() > STANDSTILL_DEG
    }

    fn degrees_from(&self, (ra, dec): (f64, f64)) -> f64 {
        let (sin_a, cos_a) = self.dec.to_radians().sin_cos();
        let (sin_b, cos_b) = dec.to_radians().sin_cos();
        let ra = ((self.ra - ra) * 15.0).to_radians();
        (sin_a * sin_b + cos_a * cos_b * ra.cos())
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees()
    }
}

/// A motion the actor asked for.
#[derive(Clone, Debug)]
pub(crate) enum Goal {
    /// Right ascension in hours and declination in degrees of date.
    Goto {
        target: (f64, f64),
        /// One refusal as below the horizon may be repeated after tracking was switched on.
        may_retry: bool,
    },
    Park,
    Home,
}

impl Goal {
    fn name(&self) -> &'static str {
        match self {
            Self::Goto { .. } => "goto",
            Self::Park => "park",
            Self::Home => "home search",
        }
    }
}

/// How far a motion has come.
#[derive(Debug)]
pub(crate) enum Phase {
    /// Another motion was stopped and brakes; the command goes out when the mount stands still.
    Stopping { deadline: Instant },
    /// The command goes out at this time.
    Settling { until: Instant },
    /// The command went out.
    Running(Box<Watch>),
}

#[derive(Debug)]
pub(crate) struct Motion {
    pub(crate) goal: Goal,
    pub(crate) phase: Phase,
    /// The first status after a start is not judged: the actor ignores an error in it.
    pub(crate) seen: bool,
}

impl Motion {
    pub(crate) fn new(goal: Goal, phase: Phase) -> Self {
        Self {
            goal,
            phase,
            seen: false,
        }
    }
}

/// Watches a motion whose command went out.
#[derive(Debug)]
pub(crate) struct Watch {
    since: Instant,
    /// The controller confirmed the command.
    acknowledged: bool,
    started: bool,
    home: Option<Homing>,
    first: Option<Reading>,
}

#[derive(Debug)]
struct Homing {
    last: Reading,
    saw_flag: bool,
    /// Without home sensors homing is a goto, done when the flag clears.
    by_goto: bool,
    still_since: Instant,
}

impl Watch {
    pub(crate) fn new(acknowledged: bool) -> Self {
        Self {
            since: Instant::now(),
            acknowledged,
            started: acknowledged,
            home: None,
            first: None,
        }
    }

    /// `true` when the motion has ended well.
    pub(crate) fn judge(
        &mut self,
        goal: &Goal,
        now: &Reading,
        coordinates_moving: bool,
        timing: &Timing,
    ) -> DeviceResult<bool> {
        let elapsed = now.started.saturating_duration_since(self.since);
        let done = match goal {
            Goal::Goto { target, .. } => Self::judge_goto(*target, now, elapsed)?,
            Goal::Park => self.judge_park(now, elapsed >= timing.motion_start)?,
            Goal::Home => self.judge_home(now, coordinates_moving, elapsed, timing)?,
        };
        if !done && elapsed >= timing.motion {
            return Err(DeviceError::new(
                ErrorKind::Timeout,
                format!(
                    "the {} did not end within {} minutes",
                    goal.name(),
                    timing.motion.as_secs() / 60
                ),
            ));
        }
        Ok(done)
    }

    fn judge_goto(target: (f64, f64), now: &Reading, elapsed: Duration) -> DeviceResult<bool> {
        if now.status.waiting_at_home {
            return Err(failed(
                "the goto waits at home (OnStep's pause at home on a meridian flip): continue it \
                 on the mount or turn that pause off",
                &now.status,
            ));
        }
        if now.status.slewing || elapsed < Duration::from_millis(200) {
            return Ok(false);
        }
        // A goto stopped on the way by a limit or by another client ends like an arrival.
        let off = now.degrees_from(target);
        if off > ARRIVAL_TOLERANCE_DEG {
            return Err(failed(
                &format!("the goto stopped {off:.2}° from the target"),
                &now.status,
            ));
        }
        Ok(true)
    }

    fn judge_park(&mut self, now: &Reading, overdue: bool) -> DeviceResult<bool> {
        let status = &now.status;
        self.started |= status.park == ParkState::Parking || status.slewing;
        match status.park {
            ParkState::Parked => Ok(!status.slewing),
            ParkState::Failed => Err(failed("the mount reports that parking failed", status)),
            ParkState::Unparked if !status.slewing && self.started => Err(failed(
                "the park was aborted on the way, the mount is unparked",
                status,
            )),
            ParkState::Unparked if !status.slewing && overdue => {
                Err(failed("parking did not start", status))
            }
            ParkState::Unparked | ParkState::Parking => Ok(false),
        }
    }

    fn judge_home(
        &mut self,
        now: &Reading,
        coordinates_moving: bool,
        elapsed: Duration,
        timing: &Timing,
    ) -> DeviceResult<bool> {
        let status = &now.status;
        let Some(home) = &mut self.home else {
            let first = self.first.get_or_insert_with(|| now.clone());
            if status.homing || status.slewing || now.moved_since(first) {
                self.home = Some(Homing {
                    last: now.clone(),
                    saw_flag: status.homing,
                    by_goto: status.homing && status.slewing,
                    still_since: now.at,
                });
                return Ok(false);
            }
            if elapsed < timing.motion_start {
                return Ok(false);
            }
            // Standing still after an accepted command: the mount is at home already.
            return if self.acknowledged || status.at_home {
                Ok(true)
            } else {
                Err(failed("the home search did not start", status))
            };
        };
        home.saw_flag |= status.homing;
        home.by_goto |= status.homing && status.slewing;
        let moved = now.moved_since(&home.last);
        home.last = now.clone();
        if home.saw_flag && !status.homing && !status.slewing && (home.by_goto || status.at_home) {
            return Ok(true);
        }
        // With home sensors and an offset the controller clears the flag at the sensors and then
        // moves the offset, which no flag shows.
        if status.homing
            || status.slewing
            || status.waiting_at_home
            || moved
            || (home.saw_flag && coordinates_moving)
        {
            home.still_since = now.at;
        }
        Ok(now.at.saturating_duration_since(home.still_since) >= timing.home_standstill)
    }
}

fn failed(message: &str, status: &Status) -> DeviceError {
    let error = if status.error == GeneralError::NONE {
        String::new()
    } else {
        format!(", controller error: {}", status.error.describe())
    };
    DeviceError::new(
        ErrorKind::Driver,
        format!("{message}{error} (status {})", status.raw),
    )
}

/// Axis motion the status does not show: a manual move braking after its stop. A tracking rate
/// of 0.05 degrees per second is about twelve times sidereal; right ascension is not scaled by
/// the declination, so it is the angle of the axis and a move near the pole counts too.
#[derive(Debug, Default)]
pub(crate) struct CoordinateMotion {
    reference: Option<(f64, f64, Instant)>,
    moving: bool,
}

impl CoordinateMotion {
    const DEG_PER_S: f64 = 0.05;
    /// The position has whole seconds: a tick between two reads 50 ms apart would look like
    /// motion.
    const SPAN: Duration = Duration::from_millis(500);

    pub(crate) fn observe(&mut self, now: &Reading) {
        if let Some((ra, dec, at)) = self.reference {
            let span = now.at.saturating_duration_since(at);
            if span < Self::SPAN {
                return;
            }
            let ra = Angle::from_hours(now.ra - ra).wrap_pm180().deg().abs();
            let moved = ra.max((now.dec - dec).abs());
            self.moving = moved / span.as_secs_f64() > Self::DEG_PER_S;
        }
        self.reference = Some((now.ra, now.dec, now.at));
    }

    pub(crate) fn moving(&self) -> bool {
        self.moving
    }

    /// The coordinates are about to jump without motion.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(raw: &str, ra: f64, at: Instant) -> Reading {
        Reading {
            status: Status::parse(raw).unwrap(),
            ra,
            dec: 40.0,
            alt: 50.0,
            az: ra * 15.0,
            sidereal_time: 6.0,
            started: at,
            at,
        }
    }

    /// Feed one reading a second after the command and return the first verdict that is not
    /// "still running", with its second.
    fn verdict(
        goal: &Goal,
        acknowledged: bool,
        steps: &[(&str, f64)],
    ) -> (usize, Result<(), String>) {
        let mut watch = Watch::new(acknowledged);
        let mut motion = CoordinateMotion::default();
        let start = watch.since;
        for (second, (raw, ra)) in steps.iter().enumerate() {
            let now = reading(raw, *ra, start + Duration::from_secs(second as u64 + 1));
            motion.observe(&now);
            match watch.judge(goal, &now, motion.moving(), &Timing::default()) {
                Ok(false) => {}
                Ok(true) => return (second, Ok(())),
                Err(error) => return (second, Err(error.message)),
            }
        }
        panic!("no verdict");
    }

    const GOTO: Goal = Goal::Goto {
        target: (5.0, 40.0),
        may_retry: false,
    };

    #[test]
    fn a_goto_ends_at_its_target_only() {
        assert_eq!(
            verdict(&GOTO, true, &[("pEW260", 3.0), ("NpEW260", 5.01)]),
            (1, Ok(()))
        );
        let (_, short) = verdict(&GOTO, true, &[("pEW260", 3.0), ("NpEW267", 4.0)]);
        let short = short.unwrap_err();
        assert!(short.contains("from the target") && short.contains("meridian limit"));
        let (_, paused) = verdict(&GOTO, true, &[("pwEo260", 3.0)]);
        assert!(paused.unwrap_err().contains("waits at home"));
    }

    #[test]
    fn a_park_ends_parked() {
        let park = |acknowledged, steps: &[(&str, f64)]| verdict(&Goal::Park, acknowledged, steps);
        assert_eq!(
            park(true, &[("nIE260", 3.0), ("nNPE260", 6.0)]),
            (1, Ok(()))
        );
        let (_, failed) = park(true, &[("nIE260", 3.0), ("nNFE269", 4.0)]);
        assert!(failed.unwrap_err().contains("parking failed"));
        let (_, aborted) = park(true, &[("nIE260", 3.0), ("nNpE260", 4.0)]);
        assert!(aborted.unwrap_err().contains("aborted"));
        // Without an answer the park gets time to start.
        let still = [("nNpE260", 3.0); 12];
        let (second, never) = park(false, &still);
        assert_eq!(second, 9);
        assert!(never.unwrap_err().contains("did not start"));
    }

    #[test]
    fn homing_ends_when_the_flag_clears_after_a_goto() {
        let (second, done) = verdict(
            &Goal::Home,
            true,
            &[
                ("nNpE260", 3.0),
                ("nphE260", 4.0),
                ("nphHE260", 6.0),
                ("nNpE260", 6.0),
            ],
        );
        assert_eq!((second, done), (3, Ok(())));
    }

    #[test]
    fn homing_with_sensors_waits_for_the_offset_move() {
        let (second, done) = verdict(
            &Goal::Home,
            true,
            &[
                ("nNphE260", 3.0),
                ("nNphE260", 4.0),
                ("nNpE260", 5.0),
                ("nNpE260", 5.5),
                ("nNpE260", 5.5),
                ("nNpE260", 5.5),
                ("nNpE260", 5.5),
                ("nNpE260", 5.5),
            ],
        );
        assert_eq!((second, done), (6, Ok(())));
    }

    #[test]
    fn an_unconfirmed_home_search_that_never_moves_fails() {
        let still = [("nNpE260", 3.0); 12];
        let (_, never) = verdict(&Goal::Home, false, &still);
        assert!(never.unwrap_err().contains("did not start"));
        assert_eq!(verdict(&Goal::Home, true, &still), (9, Ok(())));
        let home = [("nNpHE260", 3.0); 12];
        assert_eq!(verdict(&Goal::Home, false, &home), (9, Ok(())));
    }

    #[test]
    fn sidereal_drift_is_no_motion() {
        let start = Instant::now();
        let mut motion = CoordinateMotion::default();
        for second in 0..5 {
            let at = start + Duration::from_secs(second);
            motion.observe(&reading("nNpE260", 23.999 + second as f64 / 3600.0, at));
            assert!(!motion.moving());
        }
        motion.observe(&reading("nNpE260", 0.2, start + Duration::from_secs(5)));
        assert!(motion.moving());
    }
}
