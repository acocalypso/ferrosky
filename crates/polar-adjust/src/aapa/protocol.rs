// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Astrophilos
// Copyright (c) 2026 Blayzer-Astro
// Ported-From: https://github.com/Blayzer-Astro/AAPA-Controller-Plugin@f723aafb28082abb0f6626d5b26aedc56dbcb52b AAPA/AAPAControllerService.cs (status frame, moves)
// Ported-From: https://github.com/AstrophilosLab/AAPA@16e83a73cf3ef761d7f21f7f577ae4371adf6ad5 AAPA_for_softwareWIFI.ino (parseCommand, parseColonCmd, clampYTarget)

//! What goes over the wire of an AAPA.
//!
//! Controllers in the field run the original firmware or one modified by the author of the N.I.N.A.
//! plugin, whose source is not public. So the status is read field by field in any order, and
//! only the commands the plugin sends are used. A controller that refuses the speed or the
//! acceleration keeps its own.

use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

use super::AapaSettings;
use crate::adjuster::Axis;
use crate::frame::Frame;
use crate::session::Jog;
use crate::settings::AdjusterSettings;

/// Positions are kept as `f32`, which is exact up to here.
const MAX_POSITION: f64 = 16_000_000.0;
const LONGEST_COAST: f64 = 60.0;

/// What only AAPA reports. Whatever a firmware leaves out is `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Report {
    pub(crate) homed: Option<bool>,
    /// Lowest and highest altitude position; enforced by the controller once it is homed.
    pub(crate) altitude_limits: Option<[f64; 2]>,
    pub(crate) microsteps: [Option<u16>; 2],
    pub(crate) speed: [Option<u32>; 2],
    pub(crate) acceleration: [Option<u32>; 2],
}

impl Report {
    /// The limits that apply to a move of the altitude axis.
    fn active_limits(&self) -> Option<[f64; 2]> {
        self.altitude_limits.filter(|_| self.homed != Some(false))
    }

    /// How long the axes run on after a stop: they brake with their acceleration.
    pub(crate) fn coast(&self) -> Duration {
        let seconds = self
            .speed
            .iter()
            .zip(self.acceleration)
            .filter_map(|(speed, acceleration)| {
                Some(f64::from((*speed)?) / f64::from(acceleration?.max(1)))
            })
            .fold(0.0, f64::max);
        Duration::from_secs_f64(seconds.min(LONGEST_COAST))
    }
}

/// `POSX:0 POSY:0 BUSYX:0 BUSYY:0 HOMED:0 ...`; only the first four must be there.
pub(crate) fn parse_status(line: &str) -> Option<Frame> {
    let field = |name: &str| {
        line.split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .find_map(|field| {
                let (key, value) = field.split_once(':')?;
                key.eq_ignore_ascii_case(name).then_some(value)
            })
    };
    let count = |name| field(name)?.parse::<i32>().ok();
    let natural = |name| field(name)?.parse::<u32>().ok();
    let flag = |name| Some(natural(name)? != 0);

    #[allow(
        clippy::cast_precision_loss,
        reason = "exact within MAX_POSITION, beyond which nothing is moved"
    )]
    let position = [count("POSX")? as f32, count("POSY")? as f32];
    let busy = flag("BUSYX")? | flag("BUSYY")?;
    let microsteps = |name| {
        let value = u16::try_from(natural(name)?).ok()?;
        // The driver takes 0 for full steps.
        Some(value.max(1))
    };
    let limit = |name| count(name).map(f64::from);
    Some(Frame {
        state: if busy { "Run" } else { "Idle" }.to_owned(),
        position,
        version: None,
        aapa: Some(Report {
            homed: flag("HOMED"),
            altitude_limits: limit("MINY")
                .zip(limit("MAXY"))
                .map(|(low, high)| [low, high]),
            microsteps: [microsteps("MSX"), microsteps("MSY")],
            speed: [natural("SPDX"), natural("SPDY")],
            acceleration: [natural("ACCX"), natural("ACCY")],
        }),
    })
}

/// How many steps `jog` is from where `frame` found the axis. A move the controller would cut
/// short or make with another step size is refused here, before anything moves.
pub(crate) fn steps_to_go(
    jog: Jog,
    axis: Axis,
    frame: &Frame,
    settings: &AapaSettings,
) -> DeviceResult<i32> {
    let report = frame.aapa.unwrap_or_default();
    let configured = settings.axis(axis).microsteps;
    if let Some(reported) = report.microsteps[axis.index()]
        && reported != configured
    {
        return Err(DeviceError::new(
            ErrorKind::Conflict,
            format!(
                "AAPA now makes {reported} microsteps instead of {configured}; connect it again"
            ),
        ));
    }
    let position = f64::from(frame.position[axis.index()]);
    let target = match jog {
        Jog::By(steps) => position + steps.round(),
        Jog::To(target) => f64::from(target.round()),
    };
    if !(position.abs() <= MAX_POSITION && target.abs() <= MAX_POSITION) {
        return Err(DeviceError::invalid(format!(
            "step {target} is beyond what the AAPA can count; check the gear ratio"
        )));
    }
    if axis == Axis::Altitude
        && (target - position).abs() > 0.0
        && let Some([low, high]) = report.active_limits()
        && !(low..=high).contains(&target)
    {
        return Err(DeviceError::new(
            ErrorKind::Conflict,
            format!(
                "the altitude axis would go to step {target}, outside the limits {low} to {high} \
                 stored in the AAPA"
            ),
        )
        .with_reason("polar-adjuster-limit"));
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "at most twice MAX_POSITION"
    )]
    let steps = (target - position) as i32;
    Ok(steps)
}

/// The steps the controller says it started, from its reply to a move of `steps`.
pub(crate) fn accepted(reply: &str, axis: Axis, steps: i32) -> DeviceResult<i32> {
    let failed = || {
        DeviceError::new(
            ErrorKind::Driver,
            format!("AAPA did not take the move of {steps} steps: {reply}"),
        )
    };
    if refused(reply) {
        return Err(failed());
    }
    let Some((head, tail)) = reply.split_once(':') else {
        // A firmware that only acknowledges. The position tells whether the axis arrives.
        return Ok(steps);
    };
    let head = head.trim().to_ascii_uppercase();
    let of = |axis: Axis| head.starts_with(axis.letter());
    let other = match axis {
        Axis::Azimuth => Axis::Altitude,
        Axis::Altitude => Axis::Azimuth,
    };
    if of(other) {
        return Err(failed());
    }
    let started = tail.split_whitespace().next().map(str::parse::<i32>);
    match started {
        Some(Ok(started)) if of(axis) => {
            let shortened = started == 0
                || (started.signum() == steps.signum() && started.abs() <= steps.abs());
            shortened.then_some(started).ok_or_else(failed)
        }
        _ => Ok(steps),
    }
}

/// `ERR` or `ERR: reason`.
pub(crate) fn refused(reply: &str) -> bool {
    reply
        .get(..3)
        .is_some_and(|start| start.eq_ignore_ascii_case("err"))
}

/// The volatile motion profile.
pub(crate) fn configuration(settings: &AdjusterSettings) -> [String; 4] {
    [
        format!(":SPDX {}", settings.azimuth.speed),
        format!(":SPDY {}", settings.altitude.speed),
        format!(":ACCX {}", settings.aapa.azimuth.acceleration),
        format!(":ACCY {}", settings.aapa.altitude.acceleration),
    ]
}

/// Longest time a move may take: twice its trapezoidal profile, with the values the controller
/// reports, which it may have kept instead of those it was sent.
pub(crate) fn movement_timeout(
    steps: i32,
    axis: Axis,
    frame: &Frame,
    settings: &AdjusterSettings,
) -> Duration {
    let report = frame.aapa.unwrap_or_default();
    let index = axis.index();
    let speed = f64::from(
        report.speed[index]
            .unwrap_or(settings.axis(axis).speed)
            .max(1),
    );
    let acceleration = f64::from(
        report.acceleration[index]
            .unwrap_or(settings.aapa.axis(axis).acceleration)
            .max(1),
    );
    let distance = f64::from(steps).abs();
    let seconds = if distance >= speed * speed / acceleration {
        distance / speed + speed / acceleration
    } else {
        2.0 * (distance / acceleration).sqrt()
    };
    Duration::from_secs_f64(2.0 * seconds + 5.0)
}

/// Compute with the microsteps the controller really makes. `true` when that changed something.
pub(crate) fn adopt_microsteps(settings: &mut AdjusterSettings, frame: &Frame) -> bool {
    let reported = frame.aapa.unwrap_or_default().microsteps;
    let mut changed = false;
    for axis in [Axis::Azimuth, Axis::Altitude] {
        let own = settings.aapa.axis_mut(axis);
        if let Some(microsteps) = reported[axis.index()]
            && own.microsteps != microsteps
        {
            own.microsteps = microsteps;
            changed = true;
        }
    }
    settings.azimuth.steps_per_unit = settings.aapa.azimuth.steps_per_arcmin();
    settings.altitude.steps_per_unit = settings.aapa.altitude.steps_per_arcmin();
    changed
}

/// What the user should know after connecting with `settings`.
pub(crate) fn warning(frame: &Frame, settings: &AdjusterSettings) -> Option<String> {
    let mut warnings = Vec::new();
    if adopt_microsteps(&mut settings.clone(), frame) {
        warnings
            .push("The controller makes other microsteps than configured; its values are used.");
    }
    let report = frame.aapa.unwrap_or_default();
    if report.active_limits().is_none() {
        warnings.push(
            "The altitude limits are not active because the controller is not homed. Watch the \
             altitude axis while it moves.",
        );
    }
    (!warnings.is_empty()).then(|| warnings.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adjuster::AdjusterKind;

    const ORIGINAL: &str = "POSX:120 POSY:-40 BUSYX:0 BUSYY:1 HOMED:1 OFFY:200 MINY:-5000 \
                            MAXY:5000 SGY:80 DIRY:-1 HSPY:400 SGRES:12 DIAGY:0 SPDX:1500 ACCX:500 \
                            SPDY:900 ACCY:100 MSX:16 MSY:0";

    #[test]
    fn reads_the_status_of_the_original_firmware() {
        let frame = parse_status(ORIGINAL).unwrap();
        assert!(frame.is_moving());
        assert_eq!(frame.position, [120.0, -40.0]);
        let report = frame.aapa.unwrap();
        assert_eq!(report.homed, Some(true));
        assert_eq!(report.altitude_limits, Some([-5000.0, 5000.0]));
        assert_eq!(report.microsteps, [Some(16), Some(1)]);
        assert_eq!(report.coast(), Duration::from_secs(9));
    }

    #[test]
    fn reads_fields_in_any_order_and_does_without_the_optional_ones() {
        let line = "FW:2.0, homed:0; busyy:0 BUSYX:0 POSY:7 NEW:x:y POSX:-3";
        let frame = parse_status(line).unwrap();
        assert!(frame.is_idle());
        assert_eq!(frame.position, [-3.0, 7.0]);
        let report = frame.aapa.unwrap();
        assert_eq!(report.altitude_limits, None);
        assert_eq!(report.microsteps, [None, None]);
        assert_eq!(report.coast(), Duration::ZERO);
        for line in [
            "",
            "ok",
            "ERR: unknown :cmd",
            "POSX:1 POSY:2",
            "POSX:1 POSY:x BUSYX:0 BUSYY:0",
            "<Idle|MPos:0.00,0.00,0.00|>",
        ] {
            assert_eq!(parse_status(line), None, "{line}");
        }
    }

    #[test]
    fn limits_apply_to_the_homed_altitude_axis_only() {
        let settings = AapaSettings::default();
        let mut frame = parse_status(ORIGINAL).unwrap();
        frame.aapa.as_mut().unwrap().microsteps = [None; 2];
        let go = |frame: &Frame, axis, jog| steps_to_go(jog, axis, frame, &settings);
        assert_eq!(go(&frame, Axis::Altitude, Jog::By(5040.0)).unwrap(), 5040);
        let error = go(&frame, Axis::Altitude, Jog::By(5041.0)).unwrap_err();
        assert_eq!(error.reason.unwrap().id, "polar-adjuster-limit");
        assert_eq!(go(&frame, Axis::Azimuth, Jog::By(9000.0)).unwrap(), 9000);
        assert_eq!(go(&frame, Axis::Azimuth, Jog::To(0.0)).unwrap(), -120);
        assert!(go(&frame, Axis::Azimuth, Jog::By(1e9)).is_err());
        // Without the field, limits that are reported count.
        frame.aapa.as_mut().unwrap().homed = None;
        assert!(go(&frame, Axis::Altitude, Jog::By(-9000.0)).is_err());
        frame.aapa.as_mut().unwrap().homed = Some(false);
        assert_eq!(go(&frame, Axis::Altitude, Jog::By(-9000.0)).unwrap(), -9000);
    }

    #[test]
    fn the_reply_tells_what_was_started() {
        let y = |reply| accepted(reply, Axis::Altitude, -300);
        assert_eq!(y("Y: -300").unwrap(), -300);
        assert_eq!(y("Y CLAMPED: -120 (req -300)").unwrap(), -120);
        assert_eq!(y("Y CLAMPED: 0 (req -300)").unwrap(), 0);
        assert_eq!(y("OK").unwrap(), -300);
        for reply in ["ERR", "err: busy", "X: -300", "Y: 300", "Y: -301"] {
            assert_eq!(y(reply).unwrap_err().kind, ErrorKind::Driver, "{reply}");
        }
    }

    #[test]
    fn the_timeout_follows_the_profile_of_the_controller() {
        let settings = AdjusterSettings::defaults(AdjusterKind::Aapa);
        let mut frame = parse_status(ORIGINAL).unwrap();
        // 6000 steps at 1500/s, 3 s of acceleration and braking added.
        let seconds = |frame: &Frame, steps| {
            movement_timeout(steps, Axis::Azimuth, frame, &settings).as_secs_f64()
        };
        assert!((seconds(&frame, -6000) - 19.0).abs() < 1e-9);
        assert!((seconds(&frame, 500) - 9.0).abs() < 1e-9);
        frame.aapa.as_mut().unwrap().speed = [Some(150); 2];
        assert!(seconds(&frame, 6000) > 85.0);
    }
}
