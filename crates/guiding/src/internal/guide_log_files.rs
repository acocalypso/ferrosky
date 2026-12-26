// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/GuideLogFiles.cs

//! PHD2-format guide and debug log files. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/GuideLogFiles.cs`.
//!
//! The guide logs live in `<guider dir>/logs`: the per-night `InternalGuider_GuideLog_yyyy-MM-dd.txt`
//! files and the older `PinsGuider_`/`NativeGuider_` ones. A night runs from noon to noon, local
//! time, like PHD2's per-session log.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

/// File name prefix of the guide logs the engine writes.
pub const FILE_PREFIX: &str = "InternalGuider_GuideLog_";

/// One guide log file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideLogFile {
    /// Plain file name.
    pub name: String,
    /// The night (`yyyy-MM-dd`) the log belongs to, `None` when the name has no date.
    pub night: Option<String>,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Last modification.
    pub modified: Timestamp,
    /// True for the log being written.
    pub active: bool,
    /// IANA name of the zone the log's times were written in.
    pub time_zone: String,
    /// The zone's UTC offset in the evening of the night, minutes.
    pub utc_offset_minutes: i32,
}

/// The guide log directory of a guider.
#[derive(Debug, Clone)]
pub struct GuideLogFiles {
    directory: PathBuf,
}

/// The night (noon to noon, local time) a guide log belongs to.
#[must_use]
pub fn guide_log_night(local_now: DateTime) -> Date {
    local_now
        .checked_sub(12.hours())
        .map_or_else(|_| local_now.date(), DateTime::date)
}

/// `<prefix>_GuideLog_<anything>.txt` as a plain file name, no path.
#[must_use]
pub fn is_guide_log_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".txt") else {
        return false;
    };
    let Some((prefix, rest)) = stem.split_once("_GuideLog_") else {
        return false;
    };
    !prefix.is_empty()
        && prefix.chars().all(|c| c.is_ascii_alphanumeric())
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The night of a log name: the date of a per-night log, the night of the start time of an
/// older per-session one (`_yyyy-MM-dd_HHmmss`), which can be the day before its date.
#[must_use]
pub fn night_of(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".txt")?;
    let date_at = |s: &str| s.parse::<Date>().ok().filter(|_| s.len() == 10);
    // per-session: date and start time
    if let Some(split) = stem.len().checked_sub(17)
        && let Some(tail) = stem.get(split..)
        && let Some((d, t)) = tail.split_once('_')
        && t.len() == 6
        && t.bytes().all(|b| b.is_ascii_digit())
        && let Some(date) = date_at(d)
        && let (Ok(h), Ok(m), Ok(s)) = (
            t[..2].parse::<i8>(),
            t[2..4].parse::<i8>(),
            t[4..].parse::<i8>(),
        )
        && let Ok(time) = jiff::civil::Time::new(h, m, s, 0)
    {
        return Some(guide_log_night(date.to_datetime(time)).to_string());
    }
    let split = stem.len().checked_sub(10)?;
    date_at(stem.get(split..)?).map(|d| d.to_string())
}

impl GuideLogFiles {
    /// The logs of the guider whose data directory is `guider_dir` (`<guider_dir>/logs`).
    #[must_use]
    pub fn new(guider_dir: &Path) -> Self {
        Self {
            directory: guider_dir.join("logs"),
        }
    }

    /// The log directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The per-night log file of `night`.
    #[must_use]
    pub fn path_for_night(&self, night: Date) -> PathBuf {
        self.directory.join(format!("{FILE_PREFIX}{night}.txt"))
    }

    /// The guide logs, newest night first; empty when the directory does not exist.
    /// `active` is the log being written.
    #[must_use]
    pub fn list(
        &self,
        active: Option<&Path>,
        zone: &TimeZone,
        now: Timestamp,
    ) -> Vec<GuideLogFile> {
        let Ok(entries) = fs::read_dir(&self.directory) else {
            return Vec::new();
        };
        let active = active.map(|p| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()));
        let zone_id = zone.iana_name().unwrap_or("UTC").to_owned();
        let mut files = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_guide_log_name(&name) {
                continue;
            }
            // removed while listing
            let Ok(meta) = entry.metadata() else { continue };
            let night = night_of(&name);
            let path = entry.path();
            files.push(GuideLogFile {
                night: night.clone(),
                size_bytes: meta.len(),
                modified: meta
                    .modified()
                    .ok()
                    .and_then(|m| Timestamp::try_from(m).ok())
                    .unwrap_or(Timestamp::UNIX_EPOCH),
                active: active
                    .as_ref()
                    .is_some_and(|a| *a == std::path::absolute(&path).unwrap_or(path.clone())),
                time_zone: zone_id.clone(),
                utc_offset_minutes: offset_minutes(zone, night.as_deref(), now),
                name,
            });
        }
        files.sort_by(|a, b| {
            b.night
                .as_deref()
                .unwrap_or("")
                .cmp(a.night.as_deref().unwrap_or(""))
                .then(b.modified.cmp(&a.modified))
        });
        files
    }

    /// Opens a guide log for reading while it may still be written; `Ok(None)` when there is
    /// no such log or the name is not a guide log name.
    ///
    /// # Errors
    /// Other I/O errors (unreadable card, permissions), so the caller can report them.
    pub fn open(&self, name: &str) -> io::Result<Option<fs::File>> {
        if !is_guide_log_name(name) {
            return Ok(None);
        }
        match fs::File::open(self.directory.join(name)) {
            Ok(f) => Ok(Some(f)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

// The zone's offset in the evening of the night (the offset the log's times were written with,
// also across a DST change); the current one for a log without a night.
fn offset_minutes(zone: &TimeZone, night: Option<&str>, now: Timestamp) -> i32 {
    let at = night
        .and_then(|n| n.parse::<Date>().ok())
        .and_then(|d| zone.to_timestamp(d.at(18, 0, 0, 0)).ok())
        .unwrap_or(now);
    zone.to_offset(at).seconds() / 60
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn names_and_nights() {
        assert!(is_guide_log_name("InternalGuider_GuideLog_2026-03-04.txt"));
        assert!(is_guide_log_name(
            "PinsGuider_GuideLog_2026-03-04_221500.txt"
        ));
        assert!(!is_guide_log_name(
            "../InternalGuider_GuideLog_2026-03-04.txt"
        ));
        assert!(!is_guide_log_name("GuideLog_2026-03-04.txt"));
        assert_eq!(
            night_of("InternalGuider_GuideLog_2026-03-04.txt").as_deref(),
            Some("2026-03-04")
        );
        // per-session logs started after midnight belong to the night before
        assert_eq!(
            night_of("PinsGuider_GuideLog_2026-03-05_013000.txt").as_deref(),
            Some("2026-03-04")
        );
        assert_eq!(
            night_of("PinsGuider_GuideLog_2026-03-05_153000.txt").as_deref(),
            Some("2026-03-05")
        );
        assert_eq!(night_of("InternalGuider_GuideLog_x.txt"), None);
        assert_eq!(
            guide_log_night(date(2026, 3, 5).at(11, 59, 0, 0)),
            date(2026, 3, 4)
        );
        assert_eq!(
            guide_log_night(date(2026, 3, 5).at(12, 0, 0, 0)),
            date(2026, 3, 5)
        );
    }

    #[test]
    fn lists_newest_night_first_and_opens() {
        let dir = tempfile::tempdir().unwrap();
        let logs = GuideLogFiles::new(dir.path());
        assert_eq!(
            logs.list(None, &TimeZone::UTC, Timestamp::UNIX_EPOCH).len(),
            0
        );
        fs::create_dir_all(logs.directory()).unwrap();
        let a = logs.path_for_night(date(2026, 3, 4));
        let b = logs.path_for_night(date(2026, 3, 6));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "bb").unwrap();
        fs::write(logs.directory().join("other.txt"), "x").unwrap();
        let tz = TimeZone::get("Europe/Berlin").unwrap();
        let list = logs.list(Some(&b), &tz, Timestamp::UNIX_EPOCH);
        let names: Vec<_> = list.iter().map(|f| f.night.clone().unwrap()).collect();
        assert_eq!(names, ["2026-03-06", "2026-03-04"]);
        assert!(list[0].active && !list[1].active);
        assert_eq!(list[0].size_bytes, 2);
        assert_eq!(list[0].utc_offset_minutes, 60);
        assert!(
            logs.open("InternalGuider_GuideLog_2026-03-04.txt")
                .unwrap()
                .is_some()
        );
        assert!(
            logs.open("InternalGuider_GuideLog_2020-01-01.txt")
                .unwrap()
                .is_none()
        );
        assert!(logs.open("../x.txt").unwrap().is_none());
    }
}
