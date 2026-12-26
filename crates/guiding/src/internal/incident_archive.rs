// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/IncidentArchive.cs

//! The log excerpts of an incident download. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/IncidentArchive.cs`.
//!
//! An incident archive carries `settings.json` (the engine settings at the incident and the
//! guider settings now), `guide-log.txt` (the guide-log lines of the incident's time ±1 min) and
//! the application log lines of the same window, with the site location and the home directory
//! masked.
//!
//! Deviation from PINS: the application log is Ferrosky's daemon log (`ferroskyd.<date>.log`,
//! `tracing` lines that start with an RFC 3339 UTC time) instead of NINA's
//! (`yyyy-MM-ddTHH:mm:ss.ffff|LEVEL|…`, local time), so [`app_log_excerpt`] reads that format and
//! the file is called `app-log.txt` instead of `pins-log.txt`. `settings.json` lists the settings
//! sorted by name (`serde_json` keeps no insertion order).
//!
//! Every function does synchronous file I/O: call it from a blocking thread.

use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::{NoExpand, Regex, RegexBuilder};
use ferrosky_guide_engine::incidents::model::Incident;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan};

use super::guide_log_files::FILE_PREFIX;
use crate::GuiderSettingDescriptor;

/// Most lines an excerpt takes (a runaway debug log must not blow up the download).
pub const MAX_LINES: usize = 50_000;

/// Name of the application log excerpt in the archive.
pub const APP_LOG_FILE: &str = "app-log.txt";

const CALIBRATION_ROWS: [&str; 6] = [
    "West,",
    "East,",
    "Backlash,",
    "North,",
    "South,",
    "NudgeSouth,",
];

#[allow(
    clippy::expect_used,
    reason = "a constant pattern; covered by the tests"
)]
static AT_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bat (\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2})\s*$").expect("valid pattern")
});

/// Where the logs of an archive come from and what is masked in them.
#[derive(Clone, Debug)]
pub struct ArchiveSources {
    /// The per-night guide logs (`<data>/guider/logs`).
    pub guide_log_directory: PathBuf,
    /// The application logs (`ferroskyd.<date>.log`); `None` = no application log excerpt.
    pub app_log_directory: Option<PathBuf>,
    /// Site latitude, degrees (masked).
    pub latitude: Option<f64>,
    /// Site longitude, degrees (masked).
    pub longitude: Option<f64>,
    /// The user's home directory (replaced by `~`).
    pub home: Option<String>,
    /// The time zone of the guide log's times.
    pub zone: TimeZone,
}

/// C# `Extras`: `settings.json`, `guide-log.txt` and `app-log.txt` of an incident download: the
/// log lines of the incident's time ±1 min, with the site location and the home directory
/// masked.
#[must_use]
pub fn extras(
    incident: &Incident,
    settings_json: &str,
    src: &ArchiveSources,
) -> Vec<(String, String)> {
    let from = incident.start - SignedDuration::from_mins(1);
    let to = incident.end + SignedDuration::from_mins(1);
    let masked = |t: String| mask(&t, src.latitude, src.longitude, src.home.as_deref());
    let guide: Vec<String> = guide_log_files(&src.guide_log_directory, from, to, &src.zone)
        .iter()
        .flat_map(|f| guide_log_excerpt(read_lines(f).unwrap_or_default(), from, to, &src.zone))
        .collect();
    let app: Vec<String> = src.app_log_directory.as_deref().map_or_else(Vec::new, |d| {
        app_log_files(d, from, to)
            .iter()
            .flat_map(|f| app_log_excerpt(read_lines(f).unwrap_or_default(), from, to))
            .collect()
    });
    vec![
        ("settings.json".to_owned(), masked(settings_json.to_owned())),
        ("guide-log.txt".to_owned(), masked(text(guide, "guide log"))),
        (
            APP_LOG_FILE.to_owned(),
            masked(text(app, "application log")),
        ),
    ]
}

/// C# `SettingsJson`: the engine settings at the incident and the guider settings now (by
/// name, actions left out).
#[must_use]
pub fn settings_json(
    engine_settings_json: Option<&str>,
    current: &[GuiderSettingDescriptor],
) -> String {
    let at_incident = engine_settings_json
        .filter(|s| !s.is_empty())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .unwrap_or(serde_json::Value::Null);
    let now: serde_json::Map<String, serde_json::Value> = current
        .iter()
        .filter(|s| s.kind != "action")
        .map(|s| (s.name.clone(), serde_json::Value::String(s.value.clone())))
        .collect();
    let root = serde_json::json!({
        "engineSettingsAtIncident": at_incident,
        "pluginSettingsNow": now,
    });
    serde_json::to_string_pretty(&root).unwrap_or_default()
}

/// C# `GuideLogFileName`: the guide log of a night (noon to noon).
#[must_use]
pub fn guide_log_file_name(night: Date) -> String {
    format!("{FILE_PREFIX}{night}.txt")
}

/// The per-night guide logs that cover the window.
fn guide_log_files(
    directory: &Path,
    from: Timestamp,
    to: Timestamp,
    zone: &TimeZone,
) -> Vec<PathBuf> {
    let night = |t: Timestamp| {
        let local = t.to_zoned_datetime(zone.clone()).datetime();
        local
            .checked_sub(12.hours())
            .map_or_else(|_| local.date(), DateTime::date)
    };
    let first = night(from);
    let last = night(to);
    let mut files = Vec::new();
    let mut n = first;
    let limit = first.checked_add(2.days()).unwrap_or(first);
    while n <= last && n <= limit {
        let path = directory.join(guide_log_file_name(n));
        if path.is_file() {
            files.push(path);
        }
        match n.tomorrow() {
            Ok(next) => n = next,
            Err(_) => break,
        }
    }
    files
}

/// The application logs (`*.log`, the daily `ferroskyd.yyyy-MM-dd.log` files) started before
/// the window's end and written after its start (C# `PinsLogFiles`).
fn app_log_files(directory: &Path, from: Timestamp, to: Timestamp) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let end_day = to.to_zoned_datetime(TimeZone::UTC).date();
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "log") && p.is_file())
        .filter(|p| {
            let name = p
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            // the daily file's date: the part between the first and the last dot
            let started_before = name
                .split('.')
                .find_map(|part| part.parse::<Date>().ok().filter(|_| part.len() == 10))
                .is_none_or(|d| d <= end_day);
            let written_after = fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| Timestamp::try_from(m).ok())
                .is_none_or(|m| m >= from);
            started_before && written_after
        })
        .collect();
    files.sort();
    files
}

fn text(lines: Vec<String>, what: &str) -> String {
    let mut s = String::new();
    for line in lines.into_iter().take(MAX_LINES) {
        s.push_str(&line);
        s.push('\n');
    }
    if s.is_empty() {
        format!("(no {what} lines in the incident's time window)\n")
    } else {
        s
    }
}

/// C# `GuideLogExcerpt`: guide-log lines (PHD2 format) between `from` and `to`. Row times come
/// from the "… Begins at" lines plus the rows' seconds; lines without a time of their own take
/// the last known time. A section with lines in the window brings its header along. Times in
/// the log are local to `zone`.
#[must_use]
pub fn guide_log_excerpt(
    lines: impl IntoIterator<Item = String>,
    from: Timestamp,
    to: Timestamp,
    zone: &TimeZone,
) -> Vec<String> {
    struct Line {
        text: String,
        time: Option<Timestamp>,
        section: i32,
        header: bool,
    }
    let mut all: Vec<Line> = Vec::new();
    let (mut current, mut anchor): (Option<Timestamp>, Option<Timestamp>) = (None, None);
    let mut section = -1;
    let mut header = false;
    for line in lines {
        let mut is_header = false;
        let at = AT_TIME
            .captures(&line)
            .ok()
            .flatten()
            .and_then(|c| c.get(1).map(|m| m.as_str().replacen(' ', "T", 1)))
            .and_then(|s| s.parse::<DateTime>().ok());
        if let Some(local_time) = at {
            current = local(local_time, zone);
            if line.contains(" Begins at ") {
                section += 1;
                header = true;
                anchor = if line.starts_with("Guiding Begins") {
                    current
                } else {
                    None
                };
            } else {
                header = false;
            }
            is_header = header;
        } else if let Some((a, sec)) = anchor.zip(data_row_seconds(&line)) {
            current = a.checked_add(SignedDuration::from_secs_f64(sec)).ok();
            header = false;
        } else if CALIBRATION_ROWS.iter().any(|r| line.starts_with(r)) {
            header = false;
        } else {
            is_header = header;
        }
        all.push(Line {
            text: line,
            time: current,
            section,
            header: is_header,
        });
    }

    let in_window = |t: Option<Timestamp>| t.is_some_and(|v| v >= from && v <= to);
    let sections: std::collections::HashSet<i32> = all
        .iter()
        .filter(|l| !l.header && in_window(l.time))
        .map(|l| l.section)
        .collect();
    all.into_iter()
        .filter(|l| {
            if l.header {
                sections.contains(&l.section)
            } else {
                in_window(l.time)
            }
        })
        .map(|l| l.text)
        .take(MAX_LINES)
        .collect()
}

/// Application log lines (`tracing` format: an RFC 3339 time, then the level and the message)
/// between `from` and `to`; continuation lines (multi-line messages) follow their line (C#
/// `PinsLogExcerpt` for NINA's log format).
#[must_use]
pub fn app_log_excerpt(
    lines: impl IntoIterator<Item = String>,
    from: Timestamp,
    to: Timestamp,
) -> Vec<String> {
    let mut result = Vec::new();
    let mut include = false;
    for line in lines {
        let time = line
            .split_whitespace()
            .next()
            .filter(|s| {
                s.len() >= 20
                    && s.as_bytes().get(4) == Some(&b'-')
                    && s.as_bytes().get(10) == Some(&b'T')
            })
            .and_then(|s| s.parse::<Timestamp>().ok());
        if let Some(t) = time {
            include = t >= from && t <= to;
        }
        if include {
            result.push(line);
            if result.len() >= MAX_LINES {
                break;
            }
        }
    }
    result
}

/// C# `Mask`: masks the site latitude and longitude (decimal degrees with `.` or `,` and at
/// least 2 decimals, 3 near 0°; degrees-minutes(-seconds) with °, ', ", :, d/m/s or spaces;
/// leading zeros and signs included) and the home directory (replaced by `~`).
#[must_use]
pub fn mask(
    text: &str,
    latitude: Option<f64>,
    longitude: Option<f64>,
    home: Option<&str>,
) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut text = text.to_owned();
    if let Some(home) = home.filter(|h| h.len() > 1) {
        let home = home.trim_end_matches(['/', '\\']);
        if !home.is_empty() {
            text = text.replace(home, "~");
        }
    }
    LocationMask::new(latitude, longitude).apply(&text)
}

/// The compiled coordinate patterns of [`mask`], for masking many texts with one site.
#[derive(Clone, Debug, Default)]
pub struct LocationMask {
    latitude: Option<Regex>,
    longitude: Option<Regex>,
}

impl LocationMask {
    /// Compile the patterns of a site (`None`, zero or non-finite values are not masked).
    #[must_use]
    pub fn new(latitude: Option<f64>, longitude: Option<f64>) -> Self {
        let pattern = |value: Option<f64>| {
            value
                .filter(|v| v.is_finite() && *v != 0.0)
                .and_then(coordinate_pattern)
        };
        Self {
            latitude: pattern(latitude),
            longitude: pattern(longitude),
        }
    }

    /// True when nothing is masked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.latitude.is_none() && self.longitude.is_none()
    }

    /// Replace the coordinates by `<latitude>` and `<longitude>`.
    #[must_use]
    pub fn apply(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for (re, token) in [
            (&self.latitude, "<latitude>"),
            (&self.longitude, "<longitude>"),
        ] {
            if let Some(re) = re {
                text = replace(re, &text, token);
            }
        }
        text
    }
}

/// Replace the matches of `re`. The search gives up on very long texts; those go line by line, and
/// a line that is still too much is left out, because it could tell the site.
fn replace(re: &Regex, text: &str, token: &str) -> String {
    let whole = |text: &str| {
        re.try_replacen(text, 0, NoExpand(token))
            .map(std::borrow::Cow::into_owned)
    };
    whole(text).unwrap_or_else(|_| {
        text.split_inclusive('\n')
            .map(|line| {
                whole(line).unwrap_or_else(|error| {
                    tracing::warn!(
                        "InternalGuider: a line was left out of the masked text: {error}"
                    );
                    "<line left out>\n".to_owned()
                })
            })
            .collect()
    })
}

/// C# `ReadLines`: the lines of a text file another process may be writing (invalid UTF-8 is
/// replaced).
///
/// # Errors
/// The file cannot be opened or read.
pub fn read_lines(path: &Path) -> io::Result<Vec<String>> {
    let reader = BufReader::new(fs::File::open(path)?);
    let mut lines = Vec::new();
    for line in reader.split(b'\n') {
        let mut bytes = line?;
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        lines.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    Ok(lines)
}

/// .NET `Math.Round(value, digits, MidpointRounding.AwayFromZero)`.
fn round_away(value: f64, digits: i32) -> f64 {
    let power10 = 10f64.powi(digits);
    let v = value * power10;
    let whole = v.trunc();
    let fraction = v - whole;
    let rounded = if fraction.abs() >= 0.5 {
        whole + fraction.signum()
    } else {
        whole
    };
    rounded / power10
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "whole degrees and minutes of a coordinate"
)]
fn coordinate_pattern(value: f64) -> Option<Regex> {
    let a = value.abs();
    let mut patterns: Vec<String> = Vec::new();

    // decimal degrees: truncated or rounded to 2 decimals (3 near 0°) and any further digits
    let decimals: i32 = if a < 1.0 { 3 } else { 2 };
    let scale = 10f64.powi(decimals);
    let mut candidates = vec![(a * scale).trunc() / scale];
    let rounded = round_away(a, decimals);
    if rounded.to_bits() != candidates[0].to_bits() {
        candidates.push(rounded);
    }
    for d in candidates {
        let s = format!("{d:.*}", usize::try_from(decimals).unwrap_or(2));
        let (whole, fraction) = s.split_once('.')?;
        patterns.push(format!("0*{whole}[.,]{fraction}\\d*"));
    }

    // sexagesimal: whole degrees and minutes (truncated, or rounded up by the seconds), then
    // seconds or decimal minutes
    let deg = a.trunc() as i64;
    let minutes = (a - a.trunc()) * 60.0;
    let min = minutes.trunc() as i64;
    let mut pairs = vec![(deg, min)];
    if minutes - minutes.trunc() >= 59.5 / 60.0 {
        let up = if min + 1 == 60 {
            (deg + 1, 0)
        } else {
            (deg, min + 1)
        };
        if !pairs.contains(&up) {
            pairs.push(up);
        }
    }
    for (dd, mm) in pairs {
        patterns.push(format!(
            "0*{dd}\\s*(?:°|:|d|\\s)\\s*0?{mm}(?:\\s*(?:'|′|:|m|\\s)\\s*\\d{{1,2}}(?:[.,]\\d+)?(?:\\s*(?:\"|″|s))?|[.,]\\d+(?:\\s*(?:'|′))?|\\s*(?:'|′))"
        ));
    }

    RegexBuilder::new(&format!(
        "(?<![\\d.,])[-+]?(?:{})(?!\\d)",
        patterns.join("|")
    ))
    // The search counts its steps over the whole text; the default ends after about 100 KB.
    .backtrack_limit(50_000_000)
    .build()
    .ok()
}

/// Seconds of a guide or DROP row (`12,34.567,"Mount",…`), `None` for other lines.
fn data_row_seconds(line: &str) -> Option<f64> {
    if !line.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut parts = line.splitn(3, ',');
    let _frame = parts.next()?;
    let seconds = parts.next()?;
    parts.next()?;
    seconds.parse().ok()
}

fn local(local_time: DateTime, zone: &TimeZone) -> Option<Timestamp> {
    zone.to_ambiguous_timestamp(local_time).compatible().ok()
}

#[cfg(test)]
mod tests {
    // Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/MyGuider/Internal/IncidentPluginTests.cs
    use ferrosky_guide_engine::incidents::model::Incident;

    use super::*;
    use crate::internal::incident_mapping::samples;

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn the_site_is_masked_in_long_texts_and_never_passed_on_unmasked() {
        let site = LocationMask::new(Some(48.137), Some(11.575));
        let filler = "2026-09-26 02:00:00 frame 1234 dx 0.12 dy -0.34\n".repeat(40_000);
        let masked = site.apply(&format!("{filler}site 48.137 11.575\n{filler}"));
        assert!(masked.contains("site <latitude> <longitude>\n"));
        assert!(!masked.contains("48.137"));

        // A search that gives up: the other lines stay, the difficult one does not get out.
        let re = RegexBuilder::new(r"(?:a(?!x)|a(?!x))*b")
            .backtrack_limit(10_000)
            .build()
            .unwrap();
        let text = format!("one b\n{} secret b\nlast\n", "a".repeat(40));
        assert_eq!(replace(&re, &text, "-"), "one -\n<line left out>\nlast\n");
    }

    #[test]
    fn log_excerpts_cover_the_window_and_mask_the_site_and_home() {
        let dir = tempfile::tempdir().unwrap();
        let guide_logs = dir.path().join("guide");
        let app_logs = dir.path().join("app");
        fs::create_dir_all(&guide_logs).unwrap();
        fs::create_dir_all(&app_logs).unwrap();
        let mut guide = vec![
            "PHD2 version 2.6.13, Log version 2.5. Log enabled at 2026-09-25 20:00:00".to_owned(),
            String::new(),
            "Guiding Begins at 2026-09-26 02:00:00".to_owned(),
            "Dither = both axes, Dither scale = 1.000".to_owned(),
            "Frame,Time,mount,dx,dy,RARawDistance,DECRawDistance,RAGuideDistance,DECGuideDistance,RADuration,RADirection,DECDuration,DECDirection,XStep,YStep,StarMass,SNR,ErrorCode".to_owned(),
        ];
        for k in 1..=600 {
            guide.push(format!(
                "{k},{}.000,\"Mount\",0.1,0.2,0.1,0.2,0.1,0.2,100,W,0,,,,1000,20.00,0",
                k * 2
            ));
        }
        guide.push("INFO: SETTLING STATE CHANGE, Settling complete".to_owned());
        guide.push("Guiding Ends at 2026-09-26 02:20:00".to_owned());
        fs::write(
            guide_logs.join("InternalGuider_GuideLog_2026-09-25.txt"),
            guide.join("\n") + "\n",
        )
        .unwrap();

        // Ferrosky's daemon log (tracing format, UTC) instead of NINA's
        fs::write(
            app_logs.join("ferroskyd.2026-09-26.log"),
            [
                "2026-09-26T02:05:00.000000Z  INFO ferrosky: Too early",
                "2026-09-26T02:13:30.123400Z  INFO ferrosky: Site Latitude: 48.12345, Longitude: 11.56789 (48° 7' 24.4\" N, 011:34:04 E)",
                "2026-09-26T02:13:00.000000Z ERROR ferrosky: Failed to read /home/tester/.local/share/ferrosky/profiles/x.toml",
                "IOException: at 48,1234 in /home/tester/src",
                "2026-09-26T02:17:30.000000Z  INFO ferrosky: Too late",
            ]
            .join("\n")
                + "\n",
        )
        .unwrap();
        // started after the window's end
        fs::write(
            app_logs.join("ferroskyd.2026-09-27.log"),
            "2026-09-27T03:00:00.000000Z  INFO ferrosky: Started later\n",
        )
        .unwrap();

        let incident = Incident {
            start: ts("2026-09-26T02:14:00Z"),
            end: ts("2026-09-26T02:16:00Z"),
            ..samples::incident("20260926-021400-StarLost")
        };
        let src = ArchiveSources {
            guide_log_directory: guide_logs,
            app_log_directory: Some(app_logs),
            latitude: Some(48.12345),
            longitude: Some(11.56789),
            home: Some("/home/tester".into()),
            zone: TimeZone::UTC,
        };
        let extras = extras(&incident, "{\"x\":1}", &src);
        assert_eq!(
            extras.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(),
            ["settings.json", "guide-log.txt", APP_LOG_FILE]
        );
        let guide_lines: Vec<&str> = extras[1].1.split('\n').filter(|l| !l.is_empty()).collect();
        assert_eq!(
            guide_lines[0], "Guiding Begins at 2026-09-26 02:00:00",
            "the section header comes along"
        );
        assert!(guide_lines.iter().any(|l| l.starts_with("Frame,Time")));
        let rows: Vec<i32> = guide_lines
            .iter()
            .filter(|l| l.as_bytes()[0].is_ascii_digit())
            .map(|l| l.split(',').next().unwrap().parse().unwrap())
            .collect();
        assert_eq!(rows[0], 390, "02:13:00 = 780 s after the start");
        assert_eq!(*rows.last().unwrap(), 510, "02:17:00");
        assert!(!guide_lines.iter().any(|l| l.starts_with("Guiding Ends")));

        let app = &extras[2].1;
        assert!(
            !app.contains("Too early")
                && !app.contains("Too late")
                && !app.contains("Started later"),
            "{app}"
        );
        assert!(
            app.contains(
                "Site Latitude: <latitude>, Longitude: <longitude> (<latitude> N, <longitude> E)"
            ),
            "{app}"
        );
        assert!(app.contains("Failed to read ~/.local/share/ferrosky/profiles/x.toml"));
        assert!(
            app.contains("IOException: at <latitude> in ~/src"),
            "continuation lines belong to their line"
        );
        assert!(!app.contains("48.12") && !app.contains("11.56") && !app.contains("/home/tester"));
    }

    #[test]
    fn masking_handles_common_formats_without_touching_other_numbers() {
        let text = "lat 48.1235 lat2 -48.123 dms 48°07'24\" dm 48 07.4' long 11.5679 and 11,57 hfr 148.12 exposure 2.48 frame 11560";
        assert_eq!(
            mask(text, Some(48.12345), Some(11.56789), None),
            "lat <latitude> lat2 <latitude> dms <latitude> dm <latitude> long <longitude> and <longitude> hfr 148.12 exposure 2.48 frame 11560"
        );
        assert_eq!(
            mask("near 0.1234 and 0.12", Some(0.12345), None, None),
            "near <latitude> and 0.12",
            "3 decimals near 0°"
        );
        assert_eq!(
            mask("/home/me/x and /home/mean", None, None, Some("/home/me")),
            "~/x and ~an"
        );
    }

    #[test]
    fn settings_json_has_the_engine_settings_and_the_plugin_settings() {
        let setting = |name: &str, kind: &str, value: &str| GuiderSettingDescriptor {
            name: name.into(),
            label: String::new(),
            group: String::new(),
            description: String::new(),
            kind: kind.into(),
            value: value.into(),
            default_value: String::new(),
            min: None,
            max: None,
            unit: None,
            options: None,
            requires_reconnect: false,
            basic: false,
            depends_on: None,
            applies_to: None,
        };
        let json: serde_json::Value = serde_json::from_str(&settings_json(
            Some("{\"ExposureMs\":2000}"),
            &[
                setting("Gain", "int", "100"),
                setting("SimulateFault", "action", ""),
            ],
        ))
        .unwrap();
        assert_eq!(json["engineSettingsAtIncident"]["ExposureMs"], 2000);
        assert_eq!(json["pluginSettingsNow"]["Gain"], "100");
        assert!(
            !json["pluginSettingsNow"]
                .as_object()
                .unwrap()
                .contains_key("SimulateFault")
        );
        let none: serde_json::Value =
            serde_json::from_str(&settings_json(Some("{ not json"), &[])).unwrap();
        assert!(none["engineSettingsAtIncident"].is_null());
    }
}
