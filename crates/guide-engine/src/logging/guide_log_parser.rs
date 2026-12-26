// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Reader for PHD2-format guide logs (log version 2.x), as written by PHD2 itself and by
//! [`GuidingLog`](super::guiding_log::GuidingLog).
//!
//! A log file holds one or more *sessions* (each starts with the `PHD2 version ... Log enabled
//! at ...` line). A session holds calibration and guiding *sections*; each section has a header
//! (equipment, pixel scale, algorithms, pointing), its rows and its `INFO:` events. Guiding
//! sections get statistics computed with [`GuidingStatistics`].
//!
//! The reader is lenient: CRLF and LF line ends, truncated or malformed rows (skipped and
//! counted), unknown `INFO:` lines (kept as [`GuideLogEventKind::Info`]), a missing session line
//! at the start of a file and sections that never end are all accepted.

use jiff::SignedDuration;
use jiff::civil::DateTime;

use crate::core::clock::Time;
use crate::core::directions::GuideDirection;
use crate::stats::GuidingStatsBlock;
use crate::stats::guiding_statistics::{GuideStepSample, GuidingStatistics};

/// A parsed guide log file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedGuideLog {
    /// Sessions in file order.
    pub sessions: Vec<GuideLogSession>,
    /// Lines that could not be interpreted (truncated rows, unknown text).
    pub skipped_lines: usize,
}

/// One logging session (from `Log enabled` to `Log closed`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GuideLogSession {
    /// Application and version text after `PHD2 version ` (e.g. `2.6.14`).
    pub app_version: Option<String>,
    /// Operating system in brackets on the first line.
    pub os: Option<String>,
    /// Log format version.
    pub log_version: Option<String>,
    /// `Log enabled at`, local time as written.
    pub enabled_at: Option<DateTime>,
    /// `Log closed at` (or `Log disabled at`), local time as written.
    pub closed_at: Option<DateTime>,
    /// Calibration and guiding sections in order.
    pub sections: Vec<GuideLogSection>,
    /// `INFO:` lines outside a section (e.g. parameter changes before guiding).
    pub events: Vec<GuideLogEvent>,
}

/// Kind of a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuideLogSectionKind {
    /// `Calibration Begins at ...`.
    Calibration,
    /// `Guiding Begins at ...`.
    Guiding,
}

/// One calibration or guiding section.
#[derive(Debug, Clone, PartialEq)]
pub struct GuideLogSection {
    /// Calibration or guiding.
    pub kind: GuideLogSectionKind,
    /// Start (local time as written).
    pub started_at: Option<DateTime>,
    /// `Guiding Ends at` time; `None` for calibrations (no time is logged) and for sections that
    /// were cut off.
    pub ended_at: Option<DateTime>,
    /// True when the section's end line was seen.
    pub complete: bool,
    /// Header metadata.
    pub header: GuideLogHeaderInfo,
    /// Guide rows (guiding sections).
    pub samples: Vec<GuideLogSample>,
    /// Calibration step rows (calibration sections).
    pub calibration_steps: Vec<GuideLogCalibrationRow>,
    /// Per-axis calibration results (calibration sections).
    pub calibration_results: Vec<GuideLogCalibrationResult>,
    /// Outcome text of a calibration (`Calibration complete, mount = X.` or the failure message).
    pub outcome: Option<String>,
    /// Dither, settle and info markers.
    pub events: Vec<GuideLogEvent>,
    /// Statistics (guiding sections with at least one guide row).
    pub stats: Option<GuideLogStats>,
}

/// A guide algorithm from the header.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GuideLogAlgorithmInfo {
    /// Algorithm name (Hysteresis, Lowpass2, Resist Switch, ...).
    pub name: String,
    /// Settings text as written.
    pub summary: String,
    /// The settings as key/value pairs (best effort).
    pub params: Vec<(String, String)>,
}

/// Metadata from a section header.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GuideLogHeaderInfo {
    /// The header lines as written (trimmed).
    pub lines: Vec<String>,
    /// Equipment profile name.
    pub equipment_profile: Option<String>,
    /// Image scale, ″/px (`None` when unspecified).
    pub pixel_scale_arcsec: Option<f64>,
    /// Binning.
    pub binning: Option<u32>,
    /// Focal length, mm.
    pub focal_length_mm: Option<f64>,
    /// Camera name.
    pub camera: Option<String>,
    /// Exposure, ms.
    pub exposure_ms: Option<f64>,
    /// Mount name.
    pub mount: Option<String>,
    /// RA (X) guide algorithm.
    pub x_algorithm: Option<GuideLogAlgorithmInfo>,
    /// Dec (Y) guide algorithm.
    pub y_algorithm: Option<GuideLogAlgorithmInfo>,
    /// Dec guide mode (Auto, North, South, Off).
    pub dec_guide_mode: Option<String>,
    /// Maximum RA pulse, ms.
    pub max_ra_duration_ms: Option<f64>,
    /// Maximum Dec pulse, ms.
    pub max_dec_duration_ms: Option<f64>,
    /// Calibration step, ms (calibration sections).
    pub calibration_step_ms: Option<f64>,
    /// Pointing RA, hours.
    pub ra_hours: Option<f64>,
    /// Pointing Dec, degrees.
    pub dec_deg: Option<f64>,
    /// Hour angle, hours.
    pub hour_angle_hours: Option<f64>,
    /// Pier side (East, West, Unknown).
    pub pier_side: Option<String>,
    /// Altitude, degrees.
    pub altitude_deg: Option<f64>,
    /// Azimuth, degrees.
    pub azimuth_deg: Option<f64>,
    /// Lock position, px.
    pub lock_position: Option<(f64, f64)>,
    /// Star position, px.
    pub star_position: Option<(f64, f64)>,
    /// Star HFD, px.
    pub hfd_px: Option<f64>,
}

/// One guide row (`Mount` or `DROP`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GuideLogSample {
    /// Frame number.
    pub frame: u32,
    /// Seconds since guiding started.
    pub time_s: f64,
    /// True for a `DROP` row (no usable star).
    pub dropped: bool,
    /// True while dithering/settling (between a dither or `Settling started` and the end of
    /// settling).
    pub settling: bool,
    /// Camera dx, px.
    pub dx: Option<f64>,
    /// Camera dy, px.
    pub dy: Option<f64>,
    /// RA offset, px.
    pub ra_raw_px: Option<f64>,
    /// Dec offset, px.
    pub dec_raw_px: Option<f64>,
    /// RA guide distance (algorithm output), px.
    pub ra_guide_px: Option<f64>,
    /// Dec guide distance, px.
    pub dec_guide_px: Option<f64>,
    /// RA pulse, ms.
    pub ra_duration_ms: i32,
    /// RA pulse direction.
    pub ra_direction: Option<GuideDirection>,
    /// Dec pulse, ms.
    pub dec_duration_ms: i32,
    /// Dec pulse direction.
    pub dec_direction: Option<GuideDirection>,
    /// Star mass.
    pub star_mass: Option<f64>,
    /// Star SNR.
    pub snr: Option<f64>,
    /// Star HFD, px (only when the log has an `HFD` column).
    pub hfd_px: Option<f64>,
    /// PHD2 star error code (0 = ok).
    pub error_code: Option<i32>,
    /// Error text of a dropped frame.
    pub error_text: Option<String>,
}

/// A calibration step row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GuideLogCalibrationRow {
    /// Direction (West, East, North, South, Backlash).
    pub direction: String,
    /// Step number.
    pub step: i32,
    /// Offset from the start, px.
    pub dx: f64,
    /// Offset from the start, px.
    pub dy: f64,
    /// Star x, px.
    pub x: f64,
    /// Star y, px.
    pub y: f64,
    /// Distance from the start, px.
    pub distance: f64,
}

/// A per-axis calibration result (`West calibration complete. Angle = ...`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GuideLogCalibrationResult {
    /// Axis direction (West, North).
    pub direction: String,
    /// Axis angle, degrees.
    pub angle_deg: Option<f64>,
    /// Rate, px/s.
    pub rate_px_per_s: Option<f64>,
    /// Parity text.
    pub parity: Option<String>,
}

/// Kind of a log event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuideLogEventKind {
    /// `INFO: DITHER by dx, dy, ...`.
    Dither,
    /// `INFO: SETTLING STATE CHANGE, Settling started`.
    SettleBegin,
    /// Settling complete.
    SettleDone,
    /// Settling failed.
    SettleFailed,
    /// `INFO: SET LOCK POSITION`.
    LockPosition,
    /// `INFO: Guiding parameter change`.
    ParameterChange,
    /// `INFO: Server received ...`.
    ServerCommand,
    /// `INFO: Manual guide ...`.
    ManualGuide,
    /// `INFO: STAR LOST during calibration`.
    StarLost,
    /// Any other `INFO:` line.
    Info,
}

/// A marker line.
#[derive(Debug, Clone, PartialEq)]
pub struct GuideLogEvent {
    /// Kind.
    pub kind: GuideLogEventKind,
    /// Seconds since the section start: the time of the preceding row (0 before the first).
    pub time_s: f64,
    /// Frame number of the preceding row.
    pub after_frame: Option<u32>,
    /// Text after `INFO: `.
    pub text: String,
    /// Dither offset (dx, dy), px.
    pub dither: Option<(f64, f64)>,
}

/// Statistics of a guiding section.
#[derive(Debug, Clone, PartialEq)]
pub struct GuideLogStats {
    /// The [`GuidingStatistics`] session block. Arcsec values use the header pixel scale (1.0
    /// when unknown, see `pixel_scale_known`).
    pub block: GuidingStatsBlock,
    /// True when the header had a pixel scale.
    pub pixel_scale_known: bool,
    /// Guide rows (`Mount` rows).
    pub guide_frames: usize,
    /// `DROP` rows.
    pub dropped_frames: usize,
    /// Rows flagged as settling.
    pub settling_frames: usize,
    /// Dithers.
    pub dithers: usize,
    /// Time of the last row, seconds.
    pub duration_s: f64,
    /// Mean star mass of the guide rows.
    pub star_mass_avg: Option<f64>,
}

/// Parses a guide log text.
#[must_use]
pub fn parse_guide_log(text: &str) -> ParsedGuideLog {
    let mut p = Parser::default();
    for raw in text.split('\n') {
        p.line(raw.strip_suffix('\r').unwrap_or(raw));
    }
    p.finish()
}

#[derive(Default)]
struct Parser {
    log: ParsedGuideLog,
    session: Option<GuideLogSession>,
    section: Option<SectionState>,
}

struct SectionState {
    section: GuideLogSection,
    // index of each column name after the column header line; empty while in the header
    columns: Vec<String>,
    in_data: bool,
    settling: bool,
    last_time: f64,
    last_frame: Option<u32>,
}

impl Parser {
    fn session(&mut self) -> &mut GuideLogSession {
        self.session.get_or_insert_with(GuideLogSession::default)
    }

    fn close_section(&mut self) {
        if let Some(state) = self.section.take() {
            let mut section = state.section;
            if section.kind == GuideLogSectionKind::Guiding {
                section.stats = section_stats(&section);
            }
            self.session().sections.push(section);
        }
    }

    fn close_session(&mut self) {
        self.close_section();
        if let Some(s) = self.session.take() {
            self.log.sessions.push(s);
        }
    }

    fn finish(mut self) -> ParsedGuideLog {
        self.close_session();
        self.log
    }

    fn line(&mut self, raw: &str) {
        let line = raw.trim();
        if line.is_empty() {
            return;
        }
        if let Some(rest) = line.strip_prefix("PHD2 version ") {
            self.close_session();
            self.session = Some(session_line(rest));
            return;
        }
        if let Some(t) = line.strip_prefix("Calibration Begins at ") {
            self.begin_section(GuideLogSectionKind::Calibration, t);
            return;
        }
        if let Some(t) = line.strip_prefix("Guiding Begins at ") {
            self.begin_section(GuideLogSectionKind::Guiding, t);
            return;
        }
        if let Some(t) = line.strip_prefix("Guiding Ends at ") {
            if let Some(state) = self
                .section
                .as_mut()
                .filter(|s| s.section.kind == GuideLogSectionKind::Guiding)
            {
                state.section.ended_at = parse_time(t);
                state.section.complete = true;
            } else {
                self.log.skipped_lines += 1;
            }
            self.close_section();
            return;
        }
        if let Some(t) = line
            .strip_prefix("Log closed at ")
            .or_else(|| line.strip_prefix("Log disabled at "))
        {
            self.close_section();
            self.session().closed_at = parse_time(t);
            return;
        }
        if line.starts_with("Log Summary:") {
            self.close_section();
            return;
        }
        if let Some(info) = line.strip_prefix("INFO:") {
            self.info(info.trim());
            return;
        }
        match self.section.as_mut() {
            Some(state) => {
                if state.section_line(line) {
                    if state.section.complete {
                        self.close_section();
                    }
                } else {
                    self.log.skipped_lines += 1;
                }
            }
            None => self.log.skipped_lines += 1,
        }
    }

    fn begin_section(&mut self, kind: GuideLogSectionKind, time: &str) {
        self.close_section();
        self.section = Some(SectionState {
            section: GuideLogSection {
                kind,
                started_at: parse_time(time),
                ended_at: None,
                complete: false,
                header: GuideLogHeaderInfo::default(),
                samples: Vec::new(),
                calibration_steps: Vec::new(),
                calibration_results: Vec::new(),
                outcome: None,
                events: Vec::new(),
                stats: None,
            },
            columns: Vec::new(),
            in_data: false,
            settling: false,
            last_time: 0.0,
            last_frame: None,
        });
    }

    fn info(&mut self, text: &str) {
        let kind = event_kind(text);
        let dither = (kind == GuideLogEventKind::Dither)
            .then(|| dither_offset(text))
            .flatten();
        match self.section.as_mut() {
            Some(state) => {
                match kind {
                    GuideLogEventKind::Dither | GuideLogEventKind::SettleBegin => {
                        state.settling = true;
                    }
                    GuideLogEventKind::SettleDone | GuideLogEventKind::SettleFailed => {
                        state.settling = false;
                    }
                    _ => {}
                }
                state.section.events.push(GuideLogEvent {
                    kind,
                    time_s: state.last_time,
                    after_frame: state.last_frame,
                    text: text.to_owned(),
                    dither,
                });
            }
            None => self.session().events.push(GuideLogEvent {
                kind,
                time_s: 0.0,
                after_frame: None,
                text: text.to_owned(),
                dither,
            }),
        }
    }
}

impl SectionState {
    /// Handles a non-INFO line of the section; false when it could not be used.
    fn section_line(&mut self, line: &str) -> bool {
        if !self.in_data {
            if line.starts_with("Frame,Time,") || line.starts_with("Direction,Step,") {
                self.columns = split_csv(line).into_iter().map(str::to_owned).collect();
                self.in_data = true;
            } else {
                header_line(&mut self.section.header, line);
            }
            return true;
        }
        match self.section.kind {
            GuideLogSectionKind::Guiding => self.guide_row(line),
            GuideLogSectionKind::Calibration => self.calibration_line(line),
        }
    }

    fn column(&self, name: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|c| c.eq_ignore_ascii_case(name))
    }

    fn guide_row(&mut self, line: &str) -> bool {
        if !line.starts_with(|c: char| c.is_ascii_digit()) {
            return false;
        }
        let fields = split_csv(line);
        let get = |name: &str| self.column(name).and_then(|i| fields.get(i).copied());
        let num = |name: &str| get(name).and_then(|v| v.trim().parse::<f64>().ok());
        let (Some(frame), Some(time_s)) = (
            get("Frame").and_then(|v| v.trim().parse::<u32>().ok()),
            num("Time"),
        ) else {
            return false;
        };
        let mount = get("mount").map_or("", unquote);
        let dropped = mount.eq_ignore_ascii_case("DROP");
        if !dropped && !mount.eq_ignore_ascii_case("Mount") {
            // AO rows and unknown kinds are not shown
            return false;
        }
        let ra_raw = num("RARawDistance");
        let dec_raw = num("DECRawDistance");
        if !dropped && (ra_raw.is_none() || dec_raw.is_none()) {
            // truncated row
            return false;
        }
        let error_index = self.column("ErrorCode");
        let error_code = error_index
            .and_then(|i| fields.get(i))
            .and_then(|v| v.trim().parse::<i32>().ok());
        let error_text = error_index
            .and_then(|i| fields.get(i + 1))
            .map(|v| unquote(v).to_owned())
            .filter(|t| !t.is_empty());
        let duration = |name: &str| {
            get(name)
                .and_then(|v| v.trim().parse::<i32>().ok())
                .map_or(0, |d| d.max(0))
        };
        let direction = |name: &str| get(name).and_then(|v| direction(unquote(v)));
        let ra_duration_ms = duration("RADuration");
        let dec_duration_ms = duration("DECDuration");
        let sample = GuideLogSample {
            frame,
            time_s,
            dropped,
            settling: self.settling,
            dx: num("dx"),
            dy: num("dy"),
            ra_raw_px: ra_raw,
            dec_raw_px: dec_raw,
            ra_guide_px: num("RAGuideDistance"),
            dec_guide_px: num("DECGuideDistance"),
            ra_duration_ms,
            ra_direction: direction("RADirection").filter(|_| ra_duration_ms > 0),
            dec_duration_ms,
            dec_direction: direction("DECDirection").filter(|_| dec_duration_ms > 0),
            star_mass: num("StarMass"),
            snr: num("SNR"),
            hfd_px: num("HFD"),
            error_code,
            error_text,
        };
        self.last_time = time_s;
        self.last_frame = Some(frame);
        self.section.samples.push(sample);
        true
    }

    fn calibration_line(&mut self, line: &str) -> bool {
        if let Some((direction, rest)) = line.split_once(" calibration complete.") {
            let fields = key_values(rest);
            let find = |k: &str| {
                fields
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(k))
                    .map(|(_, v)| v.clone())
            };
            self.section
                .calibration_results
                .push(GuideLogCalibrationResult {
                    direction: direction.trim().to_owned(),
                    angle_deg: find("Angle").as_deref().and_then(leading_number),
                    rate_px_per_s: find("Rate").as_deref().and_then(leading_number),
                    parity: find("Parity"),
                });
            return true;
        }
        if line.starts_with("Calibration complete") {
            self.section.outcome = Some(line.to_owned());
            self.section.complete = true;
            return true;
        }
        let fields = split_csv(line);
        if fields.len() >= 7
            && fields[0].chars().all(|c| c.is_ascii_alphabetic())
            && let Ok(step) = fields[1].trim().parse::<i32>()
        {
            let n = |i: usize| fields[i].trim().parse::<f64>().ok();
            if let (Some(dx), Some(dy), Some(x), Some(y), Some(distance)) =
                (n(2), n(3), n(4), n(5), n(6))
            {
                self.section.calibration_steps.push(GuideLogCalibrationRow {
                    direction: fields[0].to_owned(),
                    step,
                    dx,
                    dy,
                    x,
                    y,
                    distance,
                });
                return true;
            }
            return false;
        }
        if line.contains(',') && line.starts_with(|c: char| c.is_ascii_alphabetic()) {
            // truncated step row
            return false;
        }
        // a failure message ends the calibration
        self.section.outcome = Some(line.to_owned());
        self.section.complete = true;
        true
    }
}

fn session_line(rest: &str) -> GuideLogSession {
    // "<version> [<os>], Log version 2.5. Log enabled at 2026-11-24 06:29:10"
    let (version, after) = rest.split_once(" [").unwrap_or((rest, ""));
    let (os, after) = after.split_once(']').unwrap_or(("", after));
    let log_version = after
        .split_once("Log version ")
        .map(|(_, v)| v.split(['.', ' ']).take(2).collect::<Vec<_>>().join("."))
        .filter(|v| !v.is_empty());
    let enabled_at = after
        .split_once("Log enabled at ")
        .and_then(|(_, t)| parse_time(t));
    GuideLogSession {
        app_version: Some(version.trim().to_owned()).filter(|v| !v.is_empty()),
        os: Some(os.trim().to_owned()).filter(|v| !v.is_empty()),
        log_version,
        enabled_at,
        ..GuideLogSession::default()
    }
}

fn parse_time(text: &str) -> Option<DateTime> {
    let t = text.trim();
    let t = t.get(..19).unwrap_or(t);
    DateTime::strptime("%Y-%m-%d %H:%M:%S", t).ok()
}

fn event_kind(text: &str) -> GuideLogEventKind {
    let upper = text.to_ascii_uppercase();
    if upper.starts_with("DITHER") {
        GuideLogEventKind::Dither
    } else if upper.starts_with("SETTLING STATE CHANGE") {
        if upper.contains("STARTED") {
            GuideLogEventKind::SettleBegin
        } else if upper.contains("FAIL") {
            GuideLogEventKind::SettleFailed
        } else {
            GuideLogEventKind::SettleDone
        }
    } else if upper.starts_with("SET LOCK POSITION") {
        GuideLogEventKind::LockPosition
    } else if upper.starts_with("GUIDING PARAMETER CHANGE") {
        GuideLogEventKind::ParameterChange
    } else if upper.starts_with("SERVER RECEIVED") {
        GuideLogEventKind::ServerCommand
    } else if upper.starts_with("MANUAL GUIDE") {
        GuideLogEventKind::ManualGuide
    } else if upper.starts_with("STAR LOST") {
        GuideLogEventKind::StarLost
    } else {
        GuideLogEventKind::Info
    }
}

/// `DITHER by 1.500, -2.250, new lock pos = ...` → (1.5, -2.25).
fn dither_offset(text: &str) -> Option<(f64, f64)> {
    let rest = text.get(text.find(" by ")? + 4..)?;
    let mut parts = rest.split(',');
    let dx = parts.next()?.trim().parse().ok()?;
    let dy = parts.next()?.trim().parse().ok()?;
    Some((dx, dy))
}

fn direction(text: &str) -> Option<GuideDirection> {
    match text.trim() {
        "N" | "North" => Some(GuideDirection::North),
        "S" | "South" => Some(GuideDirection::South),
        "E" | "East" => Some(GuideDirection::East),
        "W" | "West" => Some(GuideDirection::West),
        _ => None,
    }
}

fn unquote(v: &str) -> &str {
    let v = v.trim();
    v.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(v)
}

/// Splits a CSV line on commas outside double quotes.
fn split_csv(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                out.push(&line[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&line[start..]);
    out
}

/// The number a value starts with (`1.55 arc-sec/px` → 1.55); `None` for `Unknown`.
fn leading_number(v: &str) -> Option<f64> {
    let v = v.trim();
    let end = v
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || (i == 0 && (c == '-' || c == '+'))))
        .map_or(v.len(), |(i, _)| i);
    v[..end].parse().ok().filter(|x: &f64| x.is_finite())
}

/// `a = 1, b = 2, 3` → [(a, "1"), (b, "2, 3")]: segments without ` = ` continue the previous
/// value (positions are written as `x, y`).
fn key_values(line: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for segment in line.split(", ") {
        let segment = segment.trim();
        if let Some((k, v)) = segment.split_once(" = ") {
            out.push((k.trim().to_owned(), v.trim().to_owned()));
        } else if let Some(last) = out.last_mut() {
            last.1.push_str(", ");
            last.1.push_str(segment);
        }
    }
    out
}

/// Settings of an algorithm summary: `Hysteresis = 0.100, Aggression = 0.700` and also the
/// comma-less `Minimum move = 0.150 Aggression = 100% FastSwitch = enabled`.
fn algorithm_params(summary: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for segment in summary.split(", ") {
        let parts: Vec<&str> = segment.split(" = ").collect();
        if parts.len() < 2 {
            continue;
        }
        let mut key = parts[0].trim().to_owned();
        for (i, part) in parts.iter().enumerate().skip(1) {
            if i == parts.len() - 1 {
                out.push((key.clone(), part.trim().to_owned()));
            } else {
                let (value, next) = part.trim().split_once(' ').unwrap_or((part.trim(), ""));
                out.push((key.clone(), value.to_owned()));
                next.trim().clone_into(&mut key);
            }
        }
    }
    out
}

fn algorithm(text: &str) -> GuideLogAlgorithmInfo {
    let (name, summary) = text.split_once(", ").unwrap_or((text, ""));
    GuideLogAlgorithmInfo {
        name: name.trim().to_owned(),
        summary: summary.trim().to_owned(),
        params: algorithm_params(summary),
    }
}

fn pair(v: &str) -> Option<(f64, f64)> {
    let (a, b) = v.split_once(',')?;
    Some((a.trim().parse().ok()?, leading_number(b)?))
}

fn first_part(v: &str) -> String {
    v.split(", ").next().unwrap_or(v).trim().to_owned()
}

fn header_line(h: &mut GuideLogHeaderInfo, line: &str) {
    h.lines.push(line.to_owned());
    for (prefix, slot) in [
        ("X guide algorithm = ", &mut h.x_algorithm),
        ("Y guide algorithm = ", &mut h.y_algorithm),
    ] {
        if let Some(rest) = line.strip_prefix(prefix) {
            *slot = Some(algorithm(rest));
            return;
        }
    }
    for (key, value) in key_values(line) {
        let num = leading_number(&value);
        match key.as_str() {
            "Equipment Profile" => h.equipment_profile = Some(value),
            "Pixel scale" => h.pixel_scale_arcsec = num.filter(|s| *s > 0.0),
            "Binning" => h.binning = value.trim().parse().ok(),
            "Focal length" => h.focal_length_mm = num,
            "Camera" => h.camera = Some(first_part(&value)),
            "Exposure" => h.exposure_ms = num,
            "Mount" => h.mount = Some(first_part(&value)),
            "DEC guide mode" => h.dec_guide_mode = Some(value),
            "Max RA duration" => h.max_ra_duration_ms = num,
            "Max DEC duration" => h.max_dec_duration_ms = num,
            "Calibration Step" => h.calibration_step_ms = num,
            "RA" => h.ra_hours = num,
            "Dec" if line.starts_with("RA = ") => h.dec_deg = num,
            "Hour angle" => h.hour_angle_hours = num,
            "Pier side" => h.pier_side = Some(value),
            "Alt" => h.altitude_deg = num,
            "Az" => h.azimuth_deg = num,
            "Lock position" => h.lock_position = pair(&value),
            "Star position" => h.star_position = pair(&value),
            "HFD" => h.hfd_px = num,
            _ => {}
        }
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "frame counts are far below 2^52"
)]
fn section_stats(section: &GuideLogSection) -> Option<GuideLogStats> {
    let scale = section.header.pixel_scale_arcsec;
    let mut stats = GuidingStatistics::new(1, scale.unwrap_or(1.0)).ok()?;
    stats.declination_deg = section.header.dec_deg;
    let at = |t: f64| {
        SignedDuration::try_from_secs_f64(t.max(0.0))
            .ok()
            .and_then(|d| Time::UNIX_EPOCH.checked_add(d).ok())
            .unwrap_or(Time::UNIX_EPOCH)
    };
    stats.start(at(0.0));
    let (mut guide, mut dropped, mut settling) = (0_usize, 0_usize, 0_usize);
    let mut mass_sum = 0.0;
    let mut mass_n = 0_usize;
    let mut duration_s = 0.0_f64;
    for s in &section.samples {
        duration_s = duration_s.max(s.time_s);
        if s.settling {
            settling += 1;
        }
        if s.dropped {
            dropped += 1;
            stats.add_star_lost(at(s.time_s));
            continue;
        }
        guide += 1;
        if let Some(m) = s.star_mass {
            mass_sum += m;
            mass_n += 1;
        }
        stats.add(GuideStepSample {
            timestamp: at(s.time_s),
            ra_px: s.ra_raw_px.unwrap_or(0.0),
            dec_px: s.dec_raw_px.unwrap_or(0.0),
            ra_correction_px: s.ra_guide_px.unwrap_or(0.0),
            dec_correction_px: s.dec_guide_px.unwrap_or(0.0),
            ra_duration_ms: s.ra_duration_ms,
            dec_duration_ms: s.dec_duration_ms,
            ra_limited: false,
            dec_limited: false,
            snr: s.snr,
            star_count: None,
            excluded: s.settling,
        });
    }
    if guide == 0 {
        return None;
    }
    let snapshot = stats.get_snapshot(at(duration_s));
    Some(GuideLogStats {
        block: snapshot.session,
        pixel_scale_known: scale.is_some(),
        guide_frames: guide,
        dropped_frames: dropped,
        settling_frames: settling,
        dithers: section
            .events
            .iter()
            .filter(|e| e.kind == GuideLogEventKind::Dither)
            .count(),
        duration_s,
        star_mass_avg: (mass_n > 0).then_some(mass_sum / mass_n as f64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(split_csv("1,\"a,b\",3"), ["1", "\"a,b\"", "3"]);
        assert_eq!(leading_number("1.55 arc-sec/px"), Some(1.55));
        assert_eq!(leading_number("-1.25 hr"), Some(-1.25));
        assert_eq!(leading_number("Unknown"), None);
        assert_eq!(
            algorithm_params("Minimum move = 0.150 Aggression = 100% FastSwitch = enabled"),
            [
                ("Minimum move".to_owned(), "0.150".to_owned()),
                ("Aggression".to_owned(), "100%".to_owned()),
                ("FastSwitch".to_owned(), "enabled".to_owned())
            ]
        );
        assert_eq!(
            dither_offset("DITHER by 1.500, -2.250, new lock pos = 1, 2"),
            Some((1.5, -2.25))
        );
    }
}
