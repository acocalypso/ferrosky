// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/UmiNight.cs

//! A night of a `ProxiSky` `UMi` strain-wave mount, replayed from a PHD2 guide log
//! (`tests/data/umi/<mount>/<night>.csv.gz`, see `tests/data/umi/README.md`): the guiding runs with
//! their metadata and frames, offsets and corrections in mount px.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;

/// A night: the mount, the date, the guide camera's pixel scale and the guiding runs.
#[derive(Debug, Clone)]
pub struct UmiNight {
    /// Mount folder name.
    pub mount: String,
    /// Night (file name without extension).
    pub date: String,
    /// Guide camera pixel scale, ″/px.
    pub pixel_scale: f64,
    /// Guiding runs in order.
    pub runs: Vec<UmiRun>,
}

impl UmiNight {
    /// Length of a sidereal day in seconds.
    pub const SIDEREAL_DAY_SECONDS: f64 = 86164.0905;

    /// The folder of the nights.
    pub fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("data")
            .join("umi")
    }

    /// All nights of all mounts (or of one), oldest first.
    pub fn all(mount: Option<&str>) -> Vec<Self> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(Self::root())
            .expect("the umi data folder")
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        let mut nights = Vec::new();
        for dir in dirs {
            let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if mount.is_some_and(|m| m != name) {
                continue;
            }

            let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
                .expect("a mount folder")
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(".csv.gz"))
                })
                .collect();
            files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
            for file in files {
                nights.push(Self::load(&file));
            }
        }
        nights
    }

    /// Loads one night (CRLF or LF lines).
    pub fn load(file: &Path) -> Self {
        let mount = file
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let date = file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .split('.')
            .next()
            .unwrap_or_default()
            .to_owned();
        let mut meta: HashMap<i32, BTreeMap<String, String>> = HashMap::new();
        let mut frames: BTreeMap<i32, Vec<UmiFrame>> = BTreeMap::new();
        let mut header: Option<Vec<String>> = None;
        let mut pixel_scale = 0.0;
        let reader = BufReader::new(GzDecoder::new(File::open(file).expect("a night file")));
        for line in reader.lines() {
            let line = line.expect("a line of the night");
            let line = line.strip_suffix('\r').unwrap_or(&line);
            if line.starts_with("#run,run,") {
                header = Some(line.split(',').skip(1).map(str::to_owned).collect());
                continue;
            }

            if line.starts_with("#run,")
                && let Some(header) = &header
            {
                let v: Vec<&str> = line.split(',').skip(1).collect();
                meta.insert(
                    v[0].parse().expect("a run number"),
                    header
                        .iter()
                        .zip(&v)
                        .map(|(k, v)| (k.clone(), (*v).to_owned()))
                        .collect(),
                );
                continue;
            }

            if line.starts_with("# PHD2")
                && let Some(k) = line.find("\"/px")
                && k > 0
            {
                let from = line[..k].rfind(' ').map_or(0, |i| i + 1);
                pixel_scale = line[from..k].parse().expect("a pixel scale");
                continue;
            }

            if line.is_empty() || line.starts_with('#') || line.starts_with("frame") {
                continue;
            }

            let f: Vec<&str> = line.split(',').collect();
            let d = |i: usize| -> f64 { f[i].parse().expect("a number") };
            let frame = UmiFrame {
                frame: f[0].parse().expect("a frame number"),
                time_sec: d(1),
                settling: f[2] == "1",
                dither: f[3] == "1",
                ra_px: d(4),
                dec_px: d(5),
                ra_corr_px: d(6),
                dec_corr_px: d(7),
                dither_ra_px: d(9),
                dither_dec_px: d(10),
                snr: d(11),
            };
            let run: i32 = f[8].parse().expect("a run number");
            frames.entry(run).or_default().push(frame);
        }

        let runs = frames
            .into_iter()
            .map(|(number, list)| UmiRun::new(number, meta[&number].clone(), list))
            .collect();
        Self {
            mount,
            date,
            pixel_scale,
            runs,
        }
    }
}

/// One frame: offsets and corrections in mount px (corrections reduce a positive offset).
#[derive(Debug, Clone, Copy)]
pub struct UmiFrame {
    /// Frame number.
    pub frame: i32,
    /// Seconds since the log started.
    pub time_sec: f64,
    /// Settling after a dither.
    pub settling: bool,
    /// The lock position moved at this frame.
    pub dither: bool,
    /// RA offset, px.
    pub ra_px: f64,
    /// Dec offset, px.
    pub dec_px: f64,
    /// RA correction, px.
    pub ra_corr_px: f64,
    /// Dec correction, px.
    pub dec_corr_px: f64,
    /// RA lock change, px.
    pub dither_ra_px: f64,
    /// Dec lock change, px.
    pub dither_dec_px: f64,
    /// Star SNR.
    pub snr: f64,
}

/// A guiding run (PHD2 "Guiding Begins" to "Guiding Ends") with its header values.
#[derive(Debug, Clone)]
pub struct UmiRun {
    /// Run number.
    pub number: i32,
    /// Header values by name.
    pub meta: BTreeMap<String, String>,
    /// The frames.
    pub frames: Vec<UmiFrame>,
    /// Hour angle at the start of the run (h, from the PHD2 header, 0.01 h resolution).
    pub hour_angle: f64,
    /// Declination, degrees.
    pub declination_deg: f64,
    /// "East" or "West".
    pub pier_side: String,
    /// RA calibration rate, px/s.
    pub ra_rate_px_per_sec: f64,
    /// Dec calibration rate, px/s.
    pub dec_rate_px_per_sec: f64,
    /// Exposure, ms.
    pub exposure_ms: f64,
    /// Largest RA pulse, ms.
    pub max_ra_ms: f64,
    /// Largest Dec pulse, ms.
    pub max_dec_ms: f64,
}

impl UmiRun {
    /// A run from its header values and frames.
    pub fn new(number: i32, meta: BTreeMap<String, String>, frames: Vec<UmiFrame>) -> Self {
        let v = |k: &str| -> f64 { meta[k].parse().expect("a header number") };
        Self {
            number,
            hour_angle: v("ha_h"),
            declination_deg: v("dec_deg"),
            pier_side: meta["pier"].clone(),
            ra_rate_px_per_sec: v("ra_rate_px_s"),
            dec_rate_px_per_sec: v("dec_rate_px_s"),
            exposure_ms: v("exposure_ms"),
            max_ra_ms: v("max_ra_ms"),
            max_dec_ms: v("max_dec_ms"),
            meta,
            frames,
        }
    }

    /// Seconds between the first and the last frame.
    pub fn span_sec(&self) -> f64 {
        if self.frames.len() > 1 {
            self.frames[self.frames.len() - 1].time_sec - self.frames[0].time_sec
        } else {
            0.0
        }
    }

    /// RA axis angle (h) at a frame: hour angle + 12 h on the West pier side, as the guider forms
    /// it.
    pub fn axis_hours(&self, f: &UmiFrame) -> f64 {
        self.hour_angle
            + (f.time_sec - self.frames[0].time_sec) * 1.002_737_9 / 3600.0
            + if self.pier_side == "West" { 12.0 } else { 0.0 }
    }

    /// Open-loop position (mount px) per frame: offset + cumulative lock change + cumulative
    /// corrections, the corrections scaled by `pulse_effect` (C# default 1).
    pub fn open_loop(&self, ra: bool, pulse_effect: f64) -> Vec<f64> {
        let mut y = vec![0.0; self.frames.len()];
        let mut lock_sum = 0.0;
        let mut corr_sum = 0.0;
        for (i, f) in self.frames.iter().enumerate() {
            lock_sum += if ra { f.dither_ra_px } else { f.dither_dec_px };
            y[i] = (if ra { f.ra_px } else { f.dec_px }) + lock_sum + pulse_effect * corr_sum;
            corr_sum += if ra { f.ra_corr_px } else { f.dec_corr_px };
        }
        y
    }
}
