// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guide log viewer backend (`/guider/logs/*`): lists the internal guider's logs and, read-only,
//! PHD2's log folder, parses a log on demand (small cache keyed by path, size and mtime) and
//! maps it to the API DTOs. Every call does blocking file I/O; run it on a blocking thread.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use ferrosky_guide_engine::core::directions::GuideDirection;
use ferrosky_guide_engine::logging::guide_log_parser::{
    GuideLogAlgorithmInfo, GuideLogEvent, GuideLogEventKind, GuideLogHeaderInfo, GuideLogSample,
    GuideLogSection, GuideLogSectionKind, GuideLogStats, ParsedGuideLog, parse_guide_log,
};
use ferrosky_guiding::internal::guide_log_files::{GuideLogFiles, is_guide_log_name, night_of};
use ferrosky_proto::{
    GuideLogAlgorithmDto, GuideLogCalibrationResultDto, GuideLogCalibrationStepDto, GuideLogDto,
    GuideLogEventDto, GuideLogEventKindDto, GuideLogFileDto, GuideLogHeaderDto, GuideLogParamDto,
    GuideLogSampleDto, GuideLogSamplesDto, GuideLogSamplesQuery, GuideLogSectionDto,
    GuideLogSectionKindDto, GuideLogSessionDto, GuideLogSourceDto, GuideLogStatsDto, GuidePointDto,
    PulseDirectionDto,
};
use jiff::Timestamp;

/// Guide log viewer errors.
#[derive(Debug, thiserror::Error)]
pub enum GuideLogError {
    /// No log, session or section of that name or index.
    #[error("{0}")]
    NotFound(String),
    /// Invalid query.
    #[error("{0}")]
    Invalid(String),
    /// The file could not be read.
    #[error("guide log could not be read: {0}")]
    Io(String),
}

const CACHE_ENTRIES: usize = 3;

struct CacheEntry {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    log: Arc<ParsedGuideLog>,
}

/// Recently parsed logs.
#[derive(Default)]
pub(super) struct Cache {
    entries: Vec<CacheEntry>,
}

/// Where guide logs are looked up.
pub(super) struct GuideLogDirs {
    /// `<data>/guider` of the internal guider.
    pub(super) guider_dir: Option<PathBuf>,
    /// PHD2 log folders (read-only).
    pub(super) phd2_dirs: Vec<PathBuf>,
    /// The log the internal guider writes now.
    pub(super) active: Option<PathBuf>,
}

/// The PHD2 log folders of this user (`Documents/PHD2` on Windows and macOS, `~/PHD2` on Linux).
pub(super) fn default_phd2_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    home.map_or_else(Vec::new, |h| {
        vec![h.join("Documents").join("PHD2"), h.join("PHD2")]
    })
}

impl GuideLogDirs {
    /// All guide logs, newest night first; internal logs win over PHD2 logs of the same name.
    pub(super) fn list(&self) -> Vec<(GuideLogFileDto, PathBuf)> {
        let now = jiff::ZonedDateTime::now();
        let mut out: Vec<(GuideLogFileDto, PathBuf)> = Vec::new();
        if let Some(dir) = &self.guider_dir {
            let files = GuideLogFiles::new(dir);
            for log in files.list(self.active.as_deref(), now.time_zone(), now.timestamp()) {
                let path = files.directory().join(&log.name);
                out.push((
                    GuideLogFileDto {
                        name: log.name,
                        kind: "guide".into(),
                        size_bytes: log.size_bytes,
                        modified_at: log.modified.into(),
                        night: log.night,
                        active: log.active,
                        source: GuideLogSourceDto::Internal,
                    },
                    path,
                ));
            }
        }
        for dir in &self.phd2_dirs {
            for (file, path) in phd2_logs(dir) {
                if !out.iter().any(|(f, _)| f.name == file.name) {
                    out.push((file, path));
                }
            }
        }
        out.sort_by(|(a, _), (b, _)| {
            b.night
                .as_deref()
                .unwrap_or("")
                .cmp(a.night.as_deref().unwrap_or(""))
                .then(b.modified_at.cmp(&a.modified_at))
        });
        out
    }

    /// The listed log `name`. Only names from the listing resolve, so no path can escape the
    /// log folders.
    pub(super) fn resolve(&self, name: &str) -> Result<(GuideLogFileDto, PathBuf), GuideLogError> {
        if !is_guide_log_name(name) {
            return Err(GuideLogError::NotFound(format!("no guide log {name:?}")));
        }
        self.list()
            .into_iter()
            .find(|(f, _)| f.name == name)
            .ok_or_else(|| GuideLogError::NotFound(format!("no guide log {name:?}")))
    }
}

fn phd2_logs(dir: &Path) -> Vec<(GuideLogFileDto, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.contains("_GuideLog_") || !is_guide_log_name(&name) {
                return None;
            }
            let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
            let modified = meta
                .modified()
                .ok()
                .and_then(|m| Timestamp::try_from(m).ok())
                .unwrap_or(Timestamp::UNIX_EPOCH);
            Some((
                GuideLogFileDto {
                    night: night_of(&name),
                    name,
                    kind: "guide".into(),
                    size_bytes: meta.len(),
                    modified_at: modified.into(),
                    active: false,
                    source: GuideLogSourceDto::Phd2,
                },
                entry.path(),
            ))
        })
        .collect()
}

impl Cache {
    /// The parsed log at `path`, from the cache when the file did not change.
    pub(super) fn parsed(&mut self, path: &Path) -> Result<Arc<ParsedGuideLog>, GuideLogError> {
        let meta = fs::metadata(path).map_err(|e| GuideLogError::Io(e.to_string()))?;
        let (size, modified) = (meta.len(), meta.modified().ok());
        if let Some(hit) = self
            .entries
            .iter()
            .find(|e| e.path == path && e.size == size && e.modified == modified)
        {
            return Ok(hit.log.clone());
        }
        let bytes = fs::read(path).map_err(|e| GuideLogError::Io(e.to_string()))?;
        let log = Arc::new(parse_guide_log(&String::from_utf8_lossy(&bytes)));
        self.entries.retain(|e| e.path != path);
        self.entries.insert(
            0,
            CacheEntry {
                path: path.to_path_buf(),
                size,
                modified,
                log: log.clone(),
            },
        );
        self.entries.truncate(CACHE_ENTRIES);
        Ok(log)
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn time_text(t: Option<jiff::civil::DateTime>) -> Option<String> {
    t.map(|t| t.strftime("%Y-%m-%dT%H:%M:%S").to_string())
}

/// The summary DTO of a parsed log.
pub(super) fn log_dto(file: GuideLogFileDto, log: &ParsedGuideLog) -> GuideLogDto {
    GuideLogDto {
        file,
        skipped_lines: u64::try_from(log.skipped_lines).unwrap_or(u64::MAX),
        sessions: log
            .sessions
            .iter()
            .enumerate()
            .map(|(index, s)| GuideLogSessionDto {
                index: count(index),
                app_version: s.app_version.clone(),
                os: s.os.clone(),
                log_version: s.log_version.clone(),
                enabled_at: time_text(s.enabled_at),
                closed_at: time_text(s.closed_at),
                sections: s
                    .sections
                    .iter()
                    .enumerate()
                    .map(|(i, section)| section_dto(i, section))
                    .collect(),
                events: s.events.iter().map(event_dto).collect(),
            })
            .collect(),
    }
}

fn section_dto(index: usize, s: &GuideLogSection) -> GuideLogSectionDto {
    GuideLogSectionDto {
        index: count(index),
        kind: match s.kind {
            GuideLogSectionKind::Calibration => GuideLogSectionKindDto::Calibration,
            GuideLogSectionKind::Guiding => GuideLogSectionKindDto::Guiding,
        },
        started_at: time_text(s.started_at),
        ended_at: time_text(s.ended_at),
        complete: s.complete,
        header: header_dto(&s.header),
        sample_count: count(s.samples.len()),
        event_count: count(s.events.len()),
        calibration_steps: s
            .calibration_steps
            .iter()
            .map(|c| GuideLogCalibrationStepDto {
                direction: c.direction.clone(),
                step: c.step,
                dx: c.dx,
                dy: c.dy,
                x: c.x,
                y: c.y,
                distance: c.distance,
            })
            .collect(),
        calibration_results: s
            .calibration_results
            .iter()
            .map(|r| GuideLogCalibrationResultDto {
                direction: r.direction.clone(),
                angle_deg: r.angle_deg,
                rate_px_per_s: r.rate_px_per_s,
                parity: r.parity.clone(),
            })
            .collect(),
        outcome: s.outcome.clone(),
        stats: s.stats.as_ref().map(stats_dto),
    }
}

fn algorithm_dto(a: &GuideLogAlgorithmInfo) -> GuideLogAlgorithmDto {
    GuideLogAlgorithmDto {
        name: a.name.clone(),
        summary: a.summary.clone(),
        params: a
            .params
            .iter()
            .map(|(name, value)| GuideLogParamDto {
                name: name.clone(),
                value: value.clone(),
            })
            .collect(),
    }
}

fn point((x, y): (f64, f64)) -> GuidePointDto {
    GuidePointDto { x, y }
}

fn header_dto(h: &GuideLogHeaderInfo) -> GuideLogHeaderDto {
    GuideLogHeaderDto {
        equipment_profile: h.equipment_profile.clone(),
        pixel_scale_arcsec: h.pixel_scale_arcsec,
        binning: h.binning,
        focal_length_mm: h.focal_length_mm,
        camera: h.camera.clone(),
        exposure_ms: h.exposure_ms,
        mount: h.mount.clone(),
        ra_algorithm: h.x_algorithm.as_ref().map(algorithm_dto),
        dec_algorithm: h.y_algorithm.as_ref().map(algorithm_dto),
        dec_guide_mode: h.dec_guide_mode.clone(),
        max_ra_duration_ms: h.max_ra_duration_ms,
        max_dec_duration_ms: h.max_dec_duration_ms,
        calibration_step_ms: h.calibration_step_ms,
        ra_hours: h.ra_hours,
        dec_deg: h.dec_deg,
        hour_angle_hours: h.hour_angle_hours,
        pier_side: h.pier_side.clone(),
        altitude_deg: h.altitude_deg,
        azimuth_deg: h.azimuth_deg,
        lock_position: h.lock_position.map(point),
        star_position: h.star_position.map(point),
        hfd_px: h.hfd_px,
        lines: h.lines.clone(),
    }
}

fn stats_dto(s: &GuideLogStats) -> GuideLogStatsDto {
    let b = &s.block;
    let arcsec = |v: f64| s.pixel_scale_known.then_some(v);
    let arcsec_opt = |v: Option<f64>| v.filter(|_| s.pixel_scale_known);
    GuideLogStatsDto {
        frames: count(s.guide_frames),
        included_frames: u32::try_from(b.included_frames).unwrap_or(0),
        dropped_frames: count(s.dropped_frames),
        settling_frames: count(s.settling_frames),
        dithers: count(s.dithers),
        duration_s: s.duration_s,
        rms_ra_px: b.rms_ra_px,
        rms_dec_px: b.rms_dec_px,
        rms_total_px: b.rms_total_px,
        rms_ra_arcsec: arcsec(b.rms_ra_arcsec),
        rms_dec_arcsec: arcsec(b.rms_dec_arcsec),
        rms_total_arcsec: arcsec(b.rms_total_arcsec),
        peak_ra_px: b.peak_ra_px,
        peak_dec_px: b.peak_dec_px,
        peak_ra_arcsec: arcsec(b.peak_ra_arcsec),
        peak_dec_arcsec: arcsec(b.peak_dec_arcsec),
        ra_drift_px_per_min: b.ra_drift_px_per_min,
        dec_drift_px_per_min: b.dec_drift_px_per_min,
        ra_drift_arcsec_per_min: arcsec_opt(b.ra_drift_arcsec_per_min),
        dec_drift_arcsec_per_min: arcsec_opt(b.dec_drift_arcsec_per_min),
        polar_alignment_error_arcmin: arcsec_opt(b.polar_alignment_error_arcmin),
        oscillation_index: b.oscillation_index,
        oscillation_alert: b.oscillation_alert,
        ra_duty_percent: b.ra_duty_percent,
        dec_duty_percent: b.dec_duty_percent,
        snr_avg: b.snr_avg,
        snr_min: b.snr_min,
        star_mass_avg: s.star_mass_avg,
    }
}

fn event_dto(e: &GuideLogEvent) -> GuideLogEventDto {
    GuideLogEventDto {
        kind: match e.kind {
            GuideLogEventKind::Dither => GuideLogEventKindDto::Dither,
            GuideLogEventKind::SettleBegin => GuideLogEventKindDto::SettleBegin,
            GuideLogEventKind::SettleDone => GuideLogEventKindDto::SettleDone,
            GuideLogEventKind::SettleFailed => GuideLogEventKindDto::SettleFailed,
            GuideLogEventKind::LockPosition => GuideLogEventKindDto::LockPosition,
            GuideLogEventKind::ParameterChange => GuideLogEventKindDto::ParameterChange,
            GuideLogEventKind::ServerCommand => GuideLogEventKindDto::ServerCommand,
            GuideLogEventKind::ManualGuide => GuideLogEventKindDto::ManualGuide,
            GuideLogEventKind::StarLost => GuideLogEventKindDto::StarLost,
            GuideLogEventKind::Info => GuideLogEventKindDto::Info,
        },
        time_s: e.time_s,
        after_frame: e.after_frame,
        text: e.text.clone(),
        dither: e.dither.map(point),
    }
}

fn direction_dto(d: Option<GuideDirection>) -> Option<PulseDirectionDto> {
    d.map(|d| match d {
        GuideDirection::North => PulseDirectionDto::North,
        GuideDirection::South => PulseDirectionDto::South,
        GuideDirection::East => PulseDirectionDto::East,
        GuideDirection::West => PulseDirectionDto::West,
    })
}

fn sample_dto(s: &GuideLogSample) -> GuideLogSampleDto {
    GuideLogSampleDto {
        frame: s.frame,
        time_s: s.time_s,
        dropped: s.dropped,
        settling: s.settling,
        dx: s.dx,
        dy: s.dy,
        ra_raw_px: s.ra_raw_px,
        dec_raw_px: s.dec_raw_px,
        ra_guide_px: s.ra_guide_px,
        dec_guide_px: s.dec_guide_px,
        ra_duration_ms: s.ra_duration_ms,
        ra_direction: direction_dto(s.ra_direction),
        dec_duration_ms: s.dec_duration_ms,
        dec_direction: direction_dto(s.dec_direction),
        star_mass: s.star_mass,
        snr: s.snr,
        hfd_px: s.hfd_px,
        error_code: s.error_code,
        error_text: s.error_text.clone(),
    }
}

fn excursion(s: &GuideLogSample) -> f64 {
    s.ra_raw_px
        .unwrap_or(0.0)
        .hypot(s.dec_raw_px.unwrap_or(0.0))
}

/// At most `max` rows: each of `max` equal index buckets keeps one row, a dropped frame when it
/// has one, otherwise its largest excursion.
fn downsample<'a>(rows: &[&'a GuideLogSample], max: usize) -> Vec<&'a GuideLogSample> {
    if rows.len() <= max || max == 0 {
        return rows.to_vec();
    }
    (0..max)
        .filter_map(|bucket| {
            let start = bucket * rows.len() / max;
            let end = ((bucket + 1) * rows.len() / max).max(start + 1);
            let slice = rows.get(start..end.min(rows.len()))?;
            slice.iter().find(|s| s.dropped).copied().or_else(|| {
                slice
                    .iter()
                    .max_by(|a, b| excursion(a).total_cmp(&excursion(b)))
                    .copied()
            })
        })
        .collect()
}

/// Rows and markers of one section of session `session`.
pub(super) fn samples_dto(
    log: &ParsedGuideLog,
    session: u32,
    query: &GuideLogSamplesQuery,
) -> Result<GuideLogSamplesDto, GuideLogError> {
    let s = log
        .sessions
        .get(session as usize)
        .ok_or_else(|| GuideLogError::NotFound(format!("no session {session}")))?;
    let section_index = match query.section {
        Some(i) => i as usize,
        None => s
            .sections
            .iter()
            .position(|x| x.kind == GuideLogSectionKind::Guiding)
            .ok_or_else(|| GuideLogError::NotFound("the session has no guiding section".into()))?,
    };
    let section = s
        .sections
        .get(section_index)
        .ok_or_else(|| GuideLogError::NotFound(format!("no section {section_index}")))?;
    let from = query.from.unwrap_or(f64::NEG_INFINITY);
    let to = query.to.unwrap_or(f64::INFINITY);
    if from.is_nan() || to.is_nan() || from > to {
        return Err(GuideLogError::Invalid(
            "from must not be after to".to_owned(),
        ));
    }
    let in_range = |t: f64| t >= from && t <= to;
    let rows: Vec<&GuideLogSample> = section
        .samples
        .iter()
        .filter(|s| in_range(s.time_s))
        .collect();
    let max = query.effective_max() as usize;
    let kept = downsample(&rows, max);
    Ok(GuideLogSamplesDto {
        session,
        section: count(section_index),
        pixel_scale_arcsec: section.header.pixel_scale_arcsec,
        total_samples: count(rows.len()),
        downsampled: kept.len() < rows.len(),
        samples: kept.into_iter().map(sample_dto).collect(),
        events: section
            .events
            .iter()
            .filter(|e| in_range(e.time_s))
            .map(event_dto)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    const LOG: &str = "PHD2 version 2.6.14 [Windows], Log version 2.5. Log enabled at 2026-11-24 06:29:10\n\
Guiding Begins at 2026-11-24 06:29:20\n\
Pixel scale = 2.00 arc-sec/px, Binning = 1, Focal length = 500 mm\n\
Frame,Time,mount,dx,dy,RARawDistance,DECRawDistance,RAGuideDistance,DECGuideDistance,RADuration,RADirection,DECDuration,DECDirection,XStep,YStep,StarMass,SNR,ErrorCode\n";

    fn log_with(rows: usize) -> String {
        let mut text = LOG.to_owned();
        for i in 1..=rows {
            let ra = if i == 50 { 3.0 } else { 0.1 };
            let _ = writeln!(
                text,
                "{i},{i}.0,\"Mount\",0,0,{ra},0.1,0,0,10,W,0,,,,1000,20.00,0"
            );
            if i == 10 {
                text.push_str("INFO: DITHER by 1.000, 2.000, new lock pos = 1, 2\n");
                text.push_str("INFO: SETTLING STATE CHANGE, Settling complete\n");
            }
        }
        text
    }

    #[test]
    fn samples_are_filtered_and_downsampled() {
        let log = parse_guide_log(&log_with(100));
        let all = samples_dto(&log, 0, &GuideLogSamplesQuery::default()).unwrap();
        assert_eq!(all.samples.len(), 100);
        assert!(!all.downsampled);
        assert_eq!(all.pixel_scale_arcsec, Some(2.0));
        assert_eq!(all.events.len(), 2);

        let few = samples_dto(
            &log,
            0,
            &GuideLogSamplesQuery {
                max: Some(10),
                ..GuideLogSamplesQuery::default()
            },
        )
        .unwrap();
        assert_eq!(few.samples.len(), 10);
        assert!(few.downsampled);
        assert_eq!(few.total_samples, 100);
        assert!(
            few.samples.iter().any(|s| s.ra_raw_px == Some(3.0)),
            "peak kept"
        );

        let range = samples_dto(
            &log,
            0,
            &GuideLogSamplesQuery {
                from: Some(20.0),
                to: Some(29.0),
                ..GuideLogSamplesQuery::default()
            },
        )
        .unwrap();
        assert_eq!(range.samples.len(), 10);
        assert_eq!(range.events.len(), 0);

        assert!(matches!(
            samples_dto(&log, 1, &GuideLogSamplesQuery::default()),
            Err(GuideLogError::NotFound(_))
        ));
        assert!(matches!(
            samples_dto(
                &log,
                0,
                &GuideLogSamplesQuery {
                    from: Some(5.0),
                    to: Some(1.0),
                    ..GuideLogSamplesQuery::default()
                }
            ),
            Err(GuideLogError::Invalid(_))
        ));

        let dto = log_dto(
            GuideLogFileDto {
                name: "x".into(),
                kind: "guide".into(),
                size_bytes: 0,
                modified_at: Timestamp::UNIX_EPOCH.into(),
                night: None,
                active: false,
                source: GuideLogSourceDto::Phd2,
            },
            &log,
        );
        let stats = dto.sessions[0].sections[0].stats.as_ref().unwrap();
        assert_eq!(stats.frames, 100);
        assert!(stats.rms_ra_arcsec.is_some());
        assert_eq!(
            dto.sessions[0].enabled_at.as_deref(),
            Some("2026-11-24T06:29:10")
        );
    }

    #[test]
    fn lists_internal_and_phd2_logs_and_resolves_only_listed_names() {
        let root = tempfile::tempdir().unwrap();
        let guider = root.path().join("guider");
        let phd2 = root.path().join("phd2");
        fs::create_dir_all(guider.join("logs")).unwrap();
        fs::create_dir_all(&phd2).unwrap();
        fs::write(
            guider
                .join("logs")
                .join("InternalGuider_GuideLog_2026-11-23.txt"),
            log_with(3),
        )
        .unwrap();
        fs::write(
            phd2.join("PHD2_GuideLog_2026-11-24_062910.txt"),
            log_with(2),
        )
        .unwrap();
        // Both logs belong to the same night, so the newer file wins; make that explicit
        // because two quick writes can share one timestamp on Windows.
        fs::File::options()
            .write(true)
            .open(phd2.join("PHD2_GuideLog_2026-11-24_062910.txt"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();
        fs::write(phd2.join("PHD2_DebugLog_2026-11-24_062910.txt"), "x").unwrap();
        fs::write(root.path().join("PHD2_GuideLog_2026-01-01_000000.txt"), "x").unwrap();
        let dirs = GuideLogDirs {
            guider_dir: Some(guider.clone()),
            phd2_dirs: vec![phd2.clone(), root.path().join("missing")],
            active: Some(
                guider
                    .join("logs")
                    .join("InternalGuider_GuideLog_2026-11-23.txt"),
            ),
        };
        let list = dirs.list();
        let names: Vec<_> = list.iter().map(|(f, _)| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "PHD2_GuideLog_2026-11-24_062910.txt",
                "InternalGuider_GuideLog_2026-11-23.txt"
            ]
        );
        assert_eq!(list[0].0.source, GuideLogSourceDto::Phd2);
        assert!(list[1].0.active);
        assert_eq!(list[0].0.night.as_deref(), Some("2026-11-23"));

        let (_, path) = dirs.resolve("PHD2_GuideLog_2026-11-24_062910.txt").unwrap();
        let mut cache = Cache::default();
        let parsed = cache.parsed(&path).unwrap();
        assert_eq!(parsed.sessions[0].sections[0].samples.len(), 2);
        assert!(Arc::ptr_eq(&parsed, &cache.parsed(&path).unwrap()));
        for bad in [
            "../PHD2_GuideLog_2026-01-01_000000.txt",
            "PHD2_GuideLog_2026-01-01_000000.txt",
            "PHD2_DebugLog_2026-11-24_062910.txt",
            "..\\x.txt",
        ] {
            assert!(
                matches!(dirs.resolve(bad), Err(GuideLogError::NotFound(_))),
                "{bad}"
            );
        }
    }
}
