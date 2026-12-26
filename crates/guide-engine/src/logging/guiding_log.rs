// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012-2013 Bret McKee
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Logging/GuidingLog.cs (PHD2 src/guidinglog.cpp, src/myframe.cpp, src/guider_multistar.cpp, src/camera.cpp, src/mount.cpp, src/scope.cpp, src/guide_algorithm_*.cpp a6c02722)

//! Port of `Logging/GuidingLog.cs`: the PHD2 guide log writer (log format version 2.5), so tools
//! like PHD2 Log Viewer can analyse sessions.
//!
//! Deviation from PHD2 (as in the C#): no file handling (the host owns the writer, see
//! [`GuidingLog::file_name`] for the naming convention), no AO/step-guider rows, and the summary
//! block is always written on close.

#![allow(
    clippy::format_push_string,
    reason = "the log text is built from many small formatted pieces, as in the C#"
)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::tz::TimeZone;

use super::guide_log_records::{
    GuideLogCalibrationStep, GuideLogFrameDropped, GuideLogGlobalSettings, GuideLogGuiderSettings,
    GuideLogHeader, GuideLogMountSettings, GuideLogNoiseReduction, GuideLogPointing, GuideLogStep,
};
use crate::calibration::calibration_data::GuideParity;
use crate::core::clock::{Clock, Time};
use crate::core::directions::{DecGuideMode, GuideDirection, PierSide};
use crate::core::guide_point::GuidePoint;
use crate::stars::star::StarFindResult;

/// Formats like .NET `ToString("F<prec>", InvariantCulture)`: exact decimal expansion rounded
/// half-to-even on exact ties, `NaN`, `Infinity` and `-Infinity`.
#[must_use]
pub fn fmt_f(x: f64, prec: usize) -> String {
    if x.is_nan() {
        "NaN".to_string()
    } else if x.is_infinite() {
        if x > 0.0 { "Infinity" } else { "-Infinity" }.to_string()
    } else {
        format!("{x:.prec$}")
    }
}

fn fmt_f_opt(v: Option<f64>, prec: usize) -> String {
    v.map_or_else(|| "Unknown".to_string(), |x| fmt_f(x, prec))
}

/// Guide algorithm name and settings summary as printed in the guide log header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideLogAlgorithm {
    /// PHD2 algorithm name (Hysteresis, Lowpass, Lowpass2, Resist Switch, Predictive PEC,
    /// `ZFilter`, None).
    pub name: String,
    /// Settings summary without trailing newline.
    pub summary: String,
}

impl GuideLogAlgorithm {
    /// An algorithm with a name and summary.
    #[must_use]
    pub fn new(name: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            summary: summary.into(),
        }
    }

    /// No algorithm.
    #[must_use]
    pub fn none() -> Self {
        Self::new("None", "")
    }

    /// Hysteresis.
    #[must_use]
    pub fn hysteresis(hysteresis: f64, aggression: f64, min_move: f64) -> Self {
        Self::new(
            "Hysteresis",
            format!(
                "Hysteresis = {}, Aggression = {}, Minimum move = {}",
                fmt_f(hysteresis, 3),
                fmt_f(aggression, 3),
                fmt_f(min_move, 3)
            ),
        )
    }

    /// Resist switch; `aggression` as a fraction (1.0 = 100 %).
    #[must_use]
    pub fn resist_switch(min_move: f64, aggression: f64, fast_switch: bool) -> Self {
        Self::new(
            "Resist Switch",
            format!(
                "Minimum move = {} Aggression = {}% FastSwitch = {}",
                fmt_f(min_move, 3),
                fmt_f(aggression * 100.0, 0),
                if fast_switch { "enabled" } else { "disabled" }
            ),
        )
    }

    /// Lowpass2.
    #[must_use]
    pub fn lowpass2(aggressiveness: f64, min_move: f64) -> Self {
        Self::new(
            "Lowpass2",
            format!(
                "Aggressiveness = {}, Minimum move = {}",
                fmt_f(aggressiveness, 3),
                fmt_f(min_move, 3)
            ),
        )
    }

    /// Lowpass.
    #[must_use]
    pub fn lowpass(slope_weight: f64, min_move: f64) -> Self {
        Self::new(
            "Lowpass",
            format!(
                "Slope weight = {}, Minimum move = {}",
                fmt_f(slope_weight, 3),
                fmt_f(min_move, 3)
            ),
        )
    }
}

/// Destination of the log text (C# `TextWriter`). The host owns it: a file, a buffer, a socket.
/// Any [`std::io::Write`] is a writer; its errors are ignored, since a failing log must not stop
/// guiding.
pub trait GuideLogWriter: Send {
    /// Writes text.
    fn write_str(&mut self, s: &str);

    /// Flushes buffered text.
    fn flush(&mut self);
}

impl<W: std::io::Write + Send> GuideLogWriter for W {
    fn write_str(&mut self, s: &str) {
        let _ = self.write_all(s.as_bytes());
    }

    fn flush(&mut self) {
        let _ = std::io::Write::flush(self);
    }
}

/// Options for [`GuidingLog`].
#[derive(Debug, Clone)]
pub struct GuidingLogOptions {
    /// Application/version text written after "PHD2 version " in the first line.
    pub app_version: String,
    /// OS name written in brackets in the first line.
    pub os_name: String,
    /// Time zone for the wall-clock timestamps (PHD2 logs local time). `None` = the system time
    /// zone.
    pub time_zone: Option<TimeZone>,
    /// Flush the writer after every entry, like PHD2 does.
    pub auto_flush: bool,
}

impl Default for GuidingLogOptions {
    fn default() -> Self {
        Self {
            app_version: "InternalGuider".to_string(),
            os_name: "Linux".to_string(),
            time_zone: None,
            auto_flush: true,
        }
    }
}

struct Inner {
    writer: Box<dyn GuideLogWriter>,
    enabled: bool,
    is_guiding: bool,
    is_calibrating: bool,
    guiding_started: Time,
    calibration_count: i32,
    guide_count: i32,
    guide_duration_sec: f64,
    // the settings lines of the last guiding header, to log what changes while guiding
    logged_settings: Vec<String>,
}

/// PHD2-compatible guide log writer (port of PHD2 `GuidingLog`). Writes to a host-supplied
/// [`GuideLogWriter`]; all numbers use the invariant format and lines end in `\n`. Thread-safe.
pub struct GuidingLog {
    inner: Mutex<Inner>,
    clock: Arc<dyn Clock>,
    options: GuidingLogOptions,
    time_zone: TimeZone,
}

impl std::fmt::Debug for GuidingLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuidingLog").finish_non_exhaustive()
    }
}

impl GuidingLog {
    /// Guide log format version (PHD2 `GUIDELOG_VERSION`).
    pub const LOG_VERSION: &'static str = "2.5";

    /// File name prefix (PHD2 uses `PHD2_GuideLog_`).
    pub const FILE_PREFIX: &'static str = "InternalGuider_GuideLog_";

    /// Column header of the guiding section.
    pub const COLUMN_HEADER: &'static str = "Frame,Time,mount,dx,dy,RARawDistance,DECRawDistance,RAGuideDistance,DECGuideDistance,RADuration,RADirection,DECDuration,DECDirection,XStep,YStep,StarMass,SNR,ErrorCode";

    /// Column header of the calibration section.
    pub const CALIBRATION_COLUMN_HEADER: &'static str = "Direction,Step,dx,dy,x,y,Dist";

    /// Settling message PHD2 uses with [`notify_settling_state_change`](Self::notify_settling_state_change).
    pub const SETTLING_STARTED: &'static str = "Settling started";

    /// Settling message: complete.
    pub const SETTLING_COMPLETE: &'static str = "Settling complete";

    /// Settling message: failed.
    pub const SETTLING_FAILED: &'static str = "Settling failed";

    /// A log writing to `writer` (nothing is written until
    /// [`enable_logging`](Self::enable_logging)).
    #[must_use]
    pub fn new(
        writer: impl GuideLogWriter + 'static,
        clock: Arc<dyn Clock>,
        options: Option<GuidingLogOptions>,
    ) -> Self {
        let options = options.unwrap_or_default();
        let time_zone = options.time_zone.clone().unwrap_or_else(TimeZone::system);
        Self {
            inner: Mutex::new(Inner {
                writer: Box::new(writer),
                enabled: false,
                is_guiding: false,
                is_calibrating: false,
                guiding_started: Time::MIN,
                calibration_count: 0,
                guide_count: 0,
                guide_duration_sec: 0.0,
                logged_settings: Vec::new(),
            }),
            clock,
            options,
            time_zone,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// True while logging is enabled.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.lock().enabled
    }

    /// PHD2 guide log file name for a log started at `local_time`, e.g.
    /// `InternalGuider_GuideLog_2026-09-23_213000.txt`.
    #[must_use]
    pub fn file_name(local_time: jiff::civil::DateTime, instance_number: i32) -> String {
        let qualifier = if instance_number > 1 {
            format!("{instance_number}_")
        } else {
            String::new()
        };
        format!(
            "{}{qualifier}{}.txt",
            Self::FILE_PREFIX,
            local_time.strftime("%Y-%m-%d_%H%M%S")
        )
    }

    /// PHD2 star error code for a star find result.
    #[must_use]
    pub fn error_code(result: StarFindResult) -> i32 {
        result as i32
    }

    /// PHD2 status text for a lost star (`StarStatusStr`).
    #[must_use]
    pub fn star_lost_status(result: StarFindResult) -> &'static str {
        match result {
            StarFindResult::LowSnr => "Star lost - low SNR",
            StarFindResult::LowMass => "Star lost - low mass",
            StarFindResult::LowHfd => "Star lost - low HFD",
            StarFindResult::TooNearEdge => "Star too near edge",
            StarFindResult::MassChange => "Star lost - mass changed",
            _ => "No star found",
        }
    }

    fn format_time(&self, t: Time) -> String {
        t.to_zoned_datetime(self.time_zone.clone())
            .strftime("%Y-%m-%d %H:%M:%S")
            .to_string()
    }

    fn now(&self) -> String {
        self.format_time(self.clock.utc_now())
    }

    fn flush(&self, g: &mut Inner) {
        if self.options.auto_flush {
            g.writer.flush();
        }
    }

    /// Starts logging: writes the version line (PHD2 `EnableLogging`).
    pub fn enable_logging(&self) {
        let mut g = self.lock();
        if g.enabled {
            return;
        }
        let line = format!(
            "PHD2 version {} [{}], Log version {}. Log enabled at {}\n",
            self.options.app_version,
            self.options.os_name,
            Self::LOG_VERSION,
            self.now()
        );
        g.writer.write_str(&line);
        g.enabled = true;
        self.flush(&mut g);
    }

    /// Stops logging (PHD2 `DisableLogging`).
    pub fn disable_logging(&self) {
        let mut g = self.lock();
        if !g.enabled {
            return;
        }
        g.writer.write_str("\n");
        let line = format!("Log disabled at {}\n", self.now());
        g.writer.write_str(&line);
        self.flush(&mut g);
        g.enabled = false;
    }

    /// Writes the summary and the closing line (PHD2 `CloseGuideLog`).
    pub fn close(&self) {
        let mut g = self.lock();
        if g.enabled {
            g.writer.write_str("\n");
            let summary = format!(
                "Log Summary: calcnt:{} gcnt:{} gdur:{} gacnt:{}\n",
                g.calibration_count,
                g.guide_count,
                fmt_f(g.guide_duration_sec, 0),
                0
            );
            g.writer.write_str(&summary);
            let line = format!("Log closed at {}\n", self.now());
            g.writer.write_str(&line);
            self.flush(&mut g);
        }

        g.enabled = false;
    }

    /// Starts a calibration section (PHD2 `StartCalibration`). Uses
    /// [`GuideLogHeader::calibration_settings`].
    pub fn start_calibration(&self, header: &GuideLogHeader) {
        let mut g = self.lock();
        g.is_guiding = true;
        g.is_calibrating = true;
        if !g.enabled {
            return;
        }

        let mut s = String::from("\n");
        s += &format!("Calibration Begins at {}\n", self.now());
        s += &format!("Equipment Profile = {}\n", header.equipment_profile);
        s += &global_settings_text(&header.global);
        s += &guider_settings_text(&header.guider);
        s += &camera_text(header);

        let default_mount = GuideLogMountSettings::default();
        let mount = header.mount.as_ref().unwrap_or(&default_mount);
        s += &format!("Mount = {}", mount.name);
        if let Some(cal) = &header.calibration_settings {
            s += ", ";
            s += &format!(
                "Calibration Step = {} ms, Calibration Distance = {} px, Assume orthogonal axes = {}\n",
                cal.step_ms,
                cal.distance_px,
                if cal.assume_orthogonal { "yes" } else { "no" }
            );
            s += &guide_speed_summary(mount);
        }

        s += "\n";
        s += &pointing_info(&header.pointing);
        s += "\n";
        s += &lock_position_text(header);
        s += Self::CALIBRATION_COLUMN_HEADER;
        s += "\n";
        g.writer.write_str(&s);
        self.flush(&mut g);
    }

    /// Alias of [`start_calibration`](Self::start_calibration).
    pub fn calibration_begin(&self, header: &GuideLogHeader) {
        self.start_calibration(header);
    }

    /// One calibration step row.
    pub fn calibration_step(&self, step: &GuideLogCalibrationStep) {
        let mut g = self.lock();
        if !g.enabled {
            return;
        }
        let line = format!(
            "{},{},{},{},{},{},{}\n",
            step.direction.name(),
            step.step,
            fmt_f(step.dx, 3),
            fmt_f(step.dy, 3),
            fmt_f(step.x, 3),
            fmt_f(step.y, 3),
            fmt_f(step.distance, 3)
        );
        g.writer.write_str(&line);
        self.flush(&mut g);
    }

    /// One axis finished calibrating (PHD2 `CalibrationDirectComplete`). `direction` is "West" or
    /// "North", `angle_rad` the axis angle, `rate_px_per_ms` the rate in pixels per millisecond
    /// (logged as px/sec).
    pub fn calibration_direct_complete(
        &self,
        direction: &str,
        angle_rad: f64,
        rate_px_per_ms: f64,
        parity: GuideParity,
    ) {
        let mut g = self.lock();
        if !g.enabled {
            return;
        }
        let line = format!(
            "{direction} calibration complete. Angle = {} deg, Rate = {} px/sec, Parity = {}\n",
            fmt_f(angle_rad * 180.0 / std::f64::consts::PI, 1),
            fmt_f(rate_px_per_ms * 1000.0, 3),
            parity_str(parity)
        );
        g.writer.write_str(&line);
        self.flush(&mut g);
    }

    /// Calibration finished.
    pub fn calibration_complete(&self, mount_name: &str) {
        let mut g = self.lock();
        g.is_guiding = false;
        g.is_calibrating = false;
        if !g.enabled {
            return;
        }
        g.calibration_count += 1;
        g.writer
            .write_str(&format!("Calibration complete, mount = {mount_name}.\n"));
        self.flush(&mut g);
    }

    /// Calibration failed.
    pub fn calibration_failed(&self, message: &str) {
        let mut g = self.lock();
        g.is_guiding = false;
        g.is_calibrating = false;
        if !g.enabled {
            return;
        }
        g.writer.write_str(&format!("{message}\n"));
        self.flush(&mut g);
    }

    /// Star lost during calibration (PHD2 `CalibrationFrameDropped`).
    pub fn calibration_frame_dropped(&self, info: &GuideLogFrameDropped) {
        let mut g = self.lock();
        if !g.enabled {
            return;
        }
        let line = format!(
            "INFO: STAR LOST during calibration, Mass= {}, SNR= {}, Error= {}, Status={}\n",
            fmt_f(info.star_mass, 0),
            fmt_f(info.snr, 2),
            info.error_code,
            info.status
        );
        g.writer.write_str(&line);
        self.flush(&mut g);
    }

    /// Starts a guiding section and writes the full header (PHD2 `GuidingStarted`).
    pub fn guiding_started(&self, header: &GuideLogHeader) {
        let mut g = self.lock();
        g.is_guiding = true;
        g.is_calibrating = false;
        g.guiding_started = self.clock.utc_now();
        if !g.enabled {
            return;
        }
        g.writer.write_str("\n");
        let line = format!(
            "Guiding Begins at {}\n",
            self.format_time(g.guiding_started)
        );
        g.writer.write_str(&line);

        let settings = guiding_settings_text(header);
        g.logged_settings = settings_lines(&settings);
        let mut s = settings;
        s += &pointing_info(&header.pointing);
        s += "\n";
        s += &lock_position_text(header);
        s += Self::COLUMN_HEADER;
        s += "\n";
        g.writer.write_str(&s);
        self.flush(&mut g);
    }

    /// Alias of [`guiding_started`](Self::guiding_started).
    pub fn start_guiding(&self, header: &GuideLogHeader) {
        self.guiding_started(header);
    }

    /// Seconds since [`guiding_started`](Self::guiding_started) on the log's clock (PHD2
    /// `TimeSinceGuidingStarted`).
    #[must_use]
    pub fn time_since_guiding_started(&self) -> f64 {
        let g = self.lock();
        self.clock
            .utc_now()
            .duration_since(g.guiding_started)
            .as_secs_f64()
    }

    /// Guiding ended.
    pub fn guiding_stopped(&self) {
        let mut g = self.lock();
        let was_guiding = g.is_guiding;
        g.is_guiding = false;
        if !g.enabled {
            return;
        }
        g.guide_count += 1;
        if was_guiding {
            let d = self
                .clock
                .utc_now()
                .duration_since(g.guiding_started)
                .as_secs_f64();
            g.guide_duration_sec += d;
        }
        let line = format!("Guiding Ends at {}\n", self.now());
        g.writer.write_str(&line);
        self.flush(&mut g);
    }

    /// Alias of [`guiding_stopped`](Self::guiding_stopped).
    pub fn stop_guiding(&self) {
        self.guiding_stopped();
    }

    /// One guide step row.
    pub fn guide_step(&self, step: &GuideLogStep) {
        let mut g = self.lock();
        if !g.enabled {
            return;
        }
        let mut s = format!(
            "{},{},\"{}\",{},{},{},{},{},{},",
            step.frame_number,
            fmt_f(step.time_sec, 3),
            "Mount",
            fmt_f(step.camera_dx, 3),
            fmt_f(step.camera_dy, 3),
            fmt_f(step.ra_raw_distance, 3),
            fmt_f(step.dec_raw_distance, 3),
            fmt_f(step.ra_guide_distance, 3),
            fmt_f(step.dec_guide_distance, 3)
        );
        s += &format!(
            "{},{},{},{},,,",
            step.ra_duration_ms,
            if step.ra_duration_ms > 0 {
                direction_char(step.ra_direction)
            } else {
                ""
            },
            step.dec_duration_ms,
            if step.dec_duration_ms > 0 {
                direction_char(step.dec_direction)
            } else {
                ""
            }
        );
        s += &format!(
            "{},{},{}\n",
            fmt_f(step.star_mass, 0),
            fmt_f(step.snr, 2),
            step.error_code
        );
        g.writer.write_str(&s);
        self.flush(&mut g);
    }

    /// A guide frame without a usable star (PHD2 `FrameDropped`, the "DROP" row).
    pub fn frame_dropped(&self, info: &GuideLogFrameDropped) {
        let mut g = self.lock();
        if !g.enabled {
            return;
        }
        let line = format!(
            "{},{},\"DROP\",,,,,,,,,,,,,{},{},{},\"{}\"\n",
            info.frame_number,
            fmt_f(info.time_sec, 3),
            fmt_f(info.star_mass, 0),
            fmt_f(info.snr, 2),
            info.error_code,
            info.status
        );
        g.writer.write_str(&line);
        self.flush(&mut g);
    }

    /// Star lost: a DROP row while guiding, an INFO line while calibrating (PHD2
    /// `Guider::UpdateGuideState`).
    pub fn notify_star_lost(&self, info: &GuideLogFrameDropped) {
        let calibrating = self.lock().is_calibrating;
        if calibrating {
            self.calibration_frame_dropped(info);
        } else {
            self.frame_dropped(info);
        }
    }

    /// A dither was applied.
    pub fn notify_guiding_dithered(&self, dx: f64, dy: f64, new_lock_position: GuidePoint) {
        let mut g = self.lock();
        if !g.enabled || !g.is_guiding {
            return;
        }
        let line = format!(
            "INFO: DITHER by {}, {}, new lock pos = {}, {}\n",
            fmt_f(dx, 3),
            fmt_f(dy, 3),
            fmt_f(new_lock_position.x, 3),
            fmt_f(new_lock_position.y, 3)
        );
        g.writer.write_str(&line);
        self.flush(&mut g);
    }

    /// Settling state change; PHD2 messages are [`SETTLING_STARTED`](Self::SETTLING_STARTED),
    /// [`SETTLING_COMPLETE`](Self::SETTLING_COMPLETE) and
    /// [`SETTLING_FAILED`](Self::SETTLING_FAILED).
    pub fn notify_settling_state_change(&self, message: &str) {
        let mut g = self.lock();
        if !g.enabled {
            return;
        }
        g.writer
            .write_str(&format!("INFO: SETTLING STATE CHANGE, {message}\n"));
        self.flush(&mut g);
    }

    /// The lock position was set.
    pub fn notify_set_lock_position(&self, lock_position: GuidePoint) {
        let mut g = self.lock();
        if !g.enabled || !g.is_guiding {
            return;
        }
        let line = format!(
            "INFO: SET LOCK POSITION, new lock pos = {}, {}\n",
            fmt_f(lock_position.x, 3),
            fmt_f(lock_position.y, 3)
        );
        g.writer.write_str(&line);
        self.flush(&mut g);
    }

    /// Free-form INFO line while guiding (PHD2 Log Viewer lists it with the guide steps).
    pub fn info(&self, message: &str) {
        let mut g = self.lock();
        if !g.enabled || !g.is_guiding {
            return;
        }
        g.writer.write_str(&format!("INFO: {message}\n"));
        self.flush(&mut g);
    }

    /// A command received from a client (PHD2 logs e.g. "PAUSE", "RESUME", "STOP").
    pub fn server_command(&self, command: &str) {
        let mut g = self.lock();
        if !g.enabled || !g.is_guiding {
            return;
        }
        g.writer
            .write_str(&format!("INFO: Server received {command}\n"));
        self.flush(&mut g);
    }

    /// A manual guide pulse.
    pub fn notify_manual_guide(&self, direction: GuideDirection, duration_ms: i32) {
        let mut g = self.lock();
        if !g.enabled || !g.is_guiding {
            return;
        }
        let name = match direction {
            GuideDirection::North => "North",
            GuideDirection::South => "South",
            GuideDirection::East => "East",
            GuideDirection::West => "West",
        };
        g.writer.write_str(&format!(
            "INFO: Manual guide (Mount) {name} {duration_ms} ms\n"
        ));
        self.flush(&mut g);
    }

    /// A guiding parameter changed (double, formatted `F2`).
    pub fn set_guiding_param_f64(&self, name: &str, value: f64) {
        self.set_guiding_param(name, &fmt_f(value, 2));
    }

    /// A guiding parameter changed (integer).
    pub fn set_guiding_param_i32(&self, name: &str, value: i32) {
        self.set_guiding_param(name, &value.to_string());
    }

    /// A guiding parameter changed (boolean, `true`/`false`).
    pub fn set_guiding_param_bool(&self, name: &str, value: bool) {
        self.set_guiding_param(name, if value { "true" } else { "false" });
    }

    /// A guiding parameter changed (text).
    pub fn set_guiding_param(&self, name: &str, value: &str) {
        let mut g = self.lock();
        if !g.enabled || !g.is_guiding {
            return;
        }
        g.writer.write_str(&format!(
            "INFO: Guiding parameter change, {name} = {value}\n"
        ));
        self.flush(&mut g);
    }

    /// Settings applied while guiding: every line of the guiding header's settings part that
    /// differs from what the log showed last is written as a PHD2 parameter change ("INFO:
    /// Guiding parameter change, X guide algorithm = ...").
    pub fn settings_changed(&self, header: &GuideLogHeader) {
        let mut g = self.lock();
        if !g.enabled || !g.is_guiding || g.is_calibrating {
            return;
        }
        let lines = settings_lines(&guiding_settings_text(header));
        let mut any = false;
        let mut out = String::new();
        for line in &lines {
            if !g.logged_settings.contains(line) {
                out += &format!("INFO: Guiding parameter change, {line}\n");
                any = true;
            }
        }
        if any {
            g.writer.write_str(&out);
        }

        g.logged_settings = lines;
        if any {
            self.flush(&mut g);
        }
    }
}

fn direction_char(d: Option<GuideDirection>) -> &'static str {
    match d {
        Some(GuideDirection::North) => "N",
        Some(GuideDirection::South) => "S",
        Some(GuideDirection::East) => "E",
        Some(GuideDirection::West) => "W",
        None => "-",
    }
}

fn parity_str(p: GuideParity) -> &'static str {
    match p {
        GuideParity::Even => "Even",
        GuideParity::Odd => "Odd",
        _ => "N/A",
    }
}

fn pier_side_str(p: PierSide) -> &'static str {
    match p {
        PierSide::East => "East",
        PierSide::West => "West",
        PierSide::Unknown => "Unknown",
    }
}

fn guide_speed_summary(m: &GuideLogMountSettings) -> String {
    match (
        m.ra_guide_speed_arcsec_per_sec,
        m.dec_guide_speed_arcsec_per_sec,
    ) {
        (Some(ra), Some(dec)) => format!(
            "RA Guide Speed = {} a-s/s, Dec Guide Speed = {} a-s/s",
            fmt_f(ra, 1),
            fmt_f(dec, 1)
        ),
        _ => "RA Guide Speed = Unknown, Dec Guide Speed = Unknown".to_string(),
    }
}

fn norm360(v: f64) -> f64 {
    let v = v % 360.0;
    if v < 0.0 { v + 360.0 } else { v }
}

fn pointing_info(p: &GuideLogPointing) -> String {
    let rotator = p
        .rotator_deg
        .map_or_else(|| "N/A".to_string(), |r| fmt_f(norm360(r), 1));
    if let (Some(ra), Some(dec)) = (p.ra_hours, p.dec_deg) {
        let mut s = format!(
            "RA = {} hr, Dec = {} deg, Hour angle = {} hr, Pier side = {}, Rotator pos = {}, ",
            fmt_f(ra, 2),
            fmt_f(dec, 1),
            fmt_f_opt(p.hour_angle_hours, 2),
            pier_side_str(p.pier_side),
            rotator
        );
        s += &match (p.altitude_deg, p.azimuth_deg) {
            (Some(alt), Some(az)) => {
                format!("Alt = {} deg, Az = {} deg", fmt_f(alt, 1), fmt_f(az, 1))
            }
            _ => "Alt = Unknown, Az = Unknown".to_string(),
        };
        s
    } else {
        format!(
            "RA/Dec = Unknown, Hour angle = Unknown, Pier side = Unknown, Rotator pos = {rotator}, Alt = Unknown, Az = Unknown"
        )
    }
}

fn lock_position_text(h: &GuideLogHeader) -> String {
    format!(
        "Lock position = {}, {}, Star position = {}, {}, HFD = {} px\n",
        fmt_f(h.lock_position.x, 3),
        fmt_f(h.lock_position.y, 3),
        fmt_f(h.star_position.x, 3),
        fmt_f(h.star_position.y, 3),
        fmt_f(h.hfd, 2)
    )
}

/// The settings part of the guiding header (everything before the pointing line).
fn guiding_settings_text(h: &GuideLogHeader) -> String {
    let mut s = format!("Equipment Profile = {}\n", h.equipment_profile);
    s += &global_settings_text(&h.global);
    s += &guider_settings_text(&h.guider);
    s += &camera_text(h);
    if let Some(m) = &h.mount {
        s += &mount_settings_text(m);
    }
    s
}

fn settings_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

fn global_settings_text(g: &GuideLogGlobalSettings) -> String {
    #[allow(clippy::float_cmp, reason = "PHD2 compares with the 1.0 default")]
    let scale = match g.pixel_scale {
        Some(ps) if ps != 1.0 => format!("{} arc-sec/px", fmt_f(ps, 2)),
        _ => "unspecified".to_string(),
    };
    let fl = match g.focal_length_mm {
        Some(f) if f != 0 => format!("{f} mm"),
        _ => "unspecified".to_string(),
    };
    let nr = match g.noise_reduction {
        GuideLogNoiseReduction::None => "none",
        GuideLogNoiseReduction::Mean2x2 => "2x2 mean",
        GuideLogNoiseReduction::Median3x3 => "3x3 median",
    };
    format!(
        "Dither = {}, Dither scale = {}, Image noise reduction = {}, Guide-frame time lapse = {}, Server {}\n",
        if g.dither_ra_only {
            "RA only"
        } else {
            "both axes"
        },
        fmt_f(g.dither_scale, 3),
        nr,
        g.time_lapse_ms,
        if g.server_enabled {
            "enabled"
        } else {
            "disabled"
        }
    ) + &format!(
        "Pixel scale = {scale}, Binning = {}, Focal length = {fl}\n",
        g.binning
    )
}

fn guider_settings_text(g: &GuideLogGuiderSettings) -> String {
    let mut s = format!(
        "Search region = {} px, Star mass tolerance ",
        g.search_region_px
    );
    s += &match g.mass_change_threshold {
        Some(t) => format!("= {}%", fmt_f(t * 100.0, 1)),
        None => "disabled".to_string(),
    };

    // PHD2 quirk kept for format fidelity: the multi-star variant ends in "\n " (the next line
    // starts with a space).
    s += &if g.multi_star {
        format!(", Multi-star mode, list size = {}\n ", g.star_list_size)
    } else {
        ", Single-star mode\n".to_string()
    };
    s
}

fn camera_text(h: &GuideLogHeader) -> String {
    let Some(c) = &h.camera else {
        return String::new();
    };
    let gain = c.gain.map_or_else(String::new, |g| format!(", gain = {g}"));
    let dark = match c.dark_exposure_ms {
        Some(d) if d != 0 => format!("have dark, dark dur = {d}"),
        _ => "no dark".to_string(),
    };
    let px = c.pixel_size_um.map_or_else(
        || "unspecified".to_string(),
        |p| format!("{} um", fmt_f(p, 1)),
    );
    format!(
        "Camera = {}{gain}, full size = {} x {}, {dark}, {}, pixel size = {px}\n",
        c.name,
        c.full_width,
        c.full_height,
        if c.defect_map_in_use {
            "defect map in use"
        } else {
            "no defect map"
        }
    ) + &format!("Exposure = {} ms\n", h.exposure_ms)
}

fn mount_settings_text(m: &GuideLogMountSettings) -> String {
    let mut s = format!(
        "Mount = {},{} connected, guiding {}, ",
        m.name,
        if m.is_connected { "" } else { " not" },
        if m.guiding_enabled {
            "enabled"
        } else {
            "disabled"
        }
    );
    match m.calibration.as_ref().filter(|c| c.is_valid()) {
        Some(cal) => {
            let x_rate_px = cal.x_rate * 1000.0;
            let y_rate_px = cal.y_rate * 1000.0;
            s += &format!(
                "xAngle = {}, xRate = {}, yAngle = {}, yRate = {}, parity = {}/{}\n",
                fmt_f(cal.x_angle * 180.0 / std::f64::consts::PI, 1),
                fmt_f(x_rate_px, 3),
                fmt_f(cal.y_angle * 180.0 / std::f64::consts::PI, 1),
                fmt_f(y_rate_px, 3),
                parity_str(cal.ra_guide_parity),
                parity_str(cal.dec_guide_parity)
            );

            let scale = if cal.pixel_scale > 0.0 {
                cal.pixel_scale
            } else {
                1.0
            };
            let x_rate_as_d0 = match cal.declination {
                Some(decl) => cal.x_rate * 1000.0 / decl.cos() * scale,
                None => cal.x_rate * 1000.0 * scale,
            };
            let ortho = m.ortho_error_deg.map_or_else(
                || "unknown".to_string(),
                |oe| format!("{} deg", fmt_f(oe, 1)),
            );
            s += &format!(
                "Norm rates RA = {}\"/s @ dec 0, Dec = {}\"/s; ortho.err. = {ortho}\n",
                fmt_f(x_rate_as_d0, 1),
                fmt_f(y_rate_px * scale, 1)
            );
        }
        None => s += "not calibrated\n",
    }

    s += &format!(
        "X guide algorithm = {}, {}\n",
        m.x_algorithm.name, m.x_algorithm.summary
    );
    s += &format!(
        "Y guide algorithm = {}, {}\n",
        m.y_algorithm.name, m.y_algorithm.summary
    );
    if let Some(bl) = &m.backlash {
        s += &format!(
            "Backlash comp = {}, pulse = {} ms{}\n",
            if bl.enabled { "enabled" } else { "disabled" },
            bl.pulse_ms,
            if bl.play_model { ", model = play" } else { "" }
        );
    }
    if let Some(pulse_model) = m.pulse_model {
        s += &format!("Pulse model = {}\n", if pulse_model { "on" } else { "off" });
    }

    // Scope::GetSettingsSummary
    s += &format!(
        "Max RA duration = {}, Max DEC duration = {}, DEC guide mode = {}\n",
        m.max_ra_duration_ms,
        m.max_dec_duration_ms,
        dec_guide_mode_str(m.dec_guide_mode)
    );
    s += &guide_speed_summary(m);
    s += ", ";
    let cal_dec = m
        .calibration
        .as_ref()
        .and_then(|c| c.declination)
        .map_or_else(
            || "Unknown".to_string(),
            |cd| fmt_f(cd * 180.0 / std::f64::consts::PI, 1),
        );
    s += &format!(
        "Cal Dec = {cal_dec}, Last Cal Issue = {}, Timestamp = {}\n",
        m.last_calibration_issue, m.calibration_timestamp
    );
    s
}

fn dec_guide_mode_str(m: DecGuideMode) -> &'static str {
    match m {
        DecGuideMode::Off => "Off",
        DecGuideMode::Auto => "Auto",
        DecGuideMode::North => "North",
        DecGuideMode::South => "South",
        DecGuideMode::Drift => "Drift",
    }
}
