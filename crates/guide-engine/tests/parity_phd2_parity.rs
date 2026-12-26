// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Parity/Phd2ParityTests.cs

//! Port of `Parity/Phd2ParityTests.cs`: compares `Star::find` / `GuideStar::auto_find` with PHD2's
//! own `star.cpp`, compiled into `tools/phd2-parity` (build with `tools/phd2-parity/build.sh`).
//!
//! Skipped (the tests return early with a message) unless the environment variable
//! `PHD2_PARITY_CLI` names the built binary.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "the C# test builds its cases with the same casts"
)]

mod support;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use ferrosky_guide_engine::core::{GuideFrame, IntRect};
use ferrosky_guide_engine::simulation::DotnetRandom;
use ferrosky_guide_engine::stars::StarFindMode::{Centroid, Peak};
use ferrosky_guide_engine::stars::star_auto_finder::AutoFindDiagnostics;
use ferrosky_guide_engine::stars::{
    GuideStar, Star, StarFindMode, StarFindResult, StarFinderOptions,
};
use serde_json::Value;
use support::star_field_renderer::{PsfShape, StarFieldRenderer, SyntheticStar};

const CENTROID_TOL: f64 = 0.01;
const REL_TOL: f64 = 1e-9;

struct Harness {
    cli: PathBuf,
    work_dir: PathBuf,
}

impl Harness {
    /// `None` (skip) unless `PHD2_PARITY_CLI` points to an existing file.
    fn setup() -> Option<Self> {
        let cli = std::env::var("PHD2_PARITY_CLI")
            .ok()
            .filter(|s| !s.is_empty())?;
        let cli = PathBuf::from(cli);
        if !cli.is_file() {
            eprintln!(
                "PHD2 parity CLI not found ({}); run tools/phd2-parity/build.sh",
                cli.display()
            );
            return None;
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let work_dir =
            std::env::temp_dir().join(format!("phd2-parity-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&work_dir).expect("create work dir");
        Some(Self { cli, work_dir })
    }

    fn write_raw(&self, f: &GuideFrame, name: &str) -> PathBuf {
        let path = self.work_dir.join(format!("{name}.raw"));
        let bytes: Vec<u8> = f.pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
        std::fs::write(&path, bytes).expect("write raw frame");
        path
    }

    fn run_cli(&self, job: &str) -> Vec<Value> {
        let job_path = self.work_dir.join(format!(
            "job-{}.txt",
            self.work_dir.read_dir().map_or(0, Iterator::count)
        ));
        std::fs::write(&job_path, job).expect("write job");
        let out = Command::new(&self.cli)
            .arg(&job_path)
            .output()
            .expect("run the PHD2 parity CLI");
        assert!(
            out.status.success(),
            "CLI failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).expect("CLI JSON line"))
            .collect()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work_dir);
    }
}

fn image_line(path: &Path, f: &GuideFrame) -> String {
    let mut s = format!(
        "image {} {} {} {} {}",
        path.display(),
        f.width,
        f.height,
        f.bits_per_pixel,
        f.pedestal
    );
    if !f.subframe.is_empty() {
        let _ = write!(
            s,
            " {} {} {} {}",
            f.subframe.x, f.subframe.y, f.subframe.width, f.subframe.height
        );
    }
    s
}

#[derive(Debug, Clone, Copy)]
struct FindReq {
    sr: i32,
    x: i32,
    y: i32,
    mode: StarFindMode,
    min_hfd: f64,
    max_hfd: f64,
    max_adu: u16,
}

fn req(
    sr: i32,
    x: i32,
    y: i32,
    mode: StarFindMode,
    min_hfd: f64,
    max_hfd: f64,
    max_adu: u16,
) -> FindReq {
    FindReq {
        sr,
        x,
        y,
        mode,
        min_hfd,
        max_hfd,
        max_adu,
    }
}

struct Case {
    name: String,
    frame: GuideFrame,
    finds: Vec<FindReq>,
}

fn build_find_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let mut rng = DotnetRandom::new(2024);
    for i in 0..40 {
        let (w, h) = (120, 100);
        let x = 50.0 + rng.next_double() * 20.0;
        let y = 40.0 + rng.next_double() * 20.0;
        let flux = (800f64.ln() + rng.next_double() * (400_000f64.ln() - 800f64.ln())).exp();
        let fwhm = 1.5 + rng.next_double() * 4.5;
        let shape = if i % 3 == 0 {
            PsfShape::Moffat
        } else {
            PsfShape::Gaussian
        };
        let bpp: i32 = if i % 7 == 0 {
            8
        } else if i % 5 == 0 {
            12
        } else {
            16
        };
        let mut r = StarFieldRenderer::new(w, h);
        r.seed = 500 + i;
        r.background = if bpp == 8 {
            5.0 + rng.next_double() * 10.0
        } else {
            50.0 + rng.next_double() * 400.0
        };
        r.bias = if bpp == 8 {
            10.0
        } else {
            f64::from(200 + rng.next_max(400))
        };
        r.read_noise = if bpp == 8 {
            1.0 + rng.next_double() * 2.0
        } else {
            2.0 + rng.next_double() * 12.0
        };
        r.gain = if bpp == 8 {
            0.05
        } else {
            0.5 + rng.next_double()
        };
        r.bits_per_pixel = bpp;
        let full = ((1i32 << bpp) - 1) as u16;
        r.saturation = if i % 4 == 0 {
            if bpp == 16 { 30000 } else { full }
        } else {
            full
        };
        let mut st = SyntheticStar::new(x, y, if bpp == 8 { flux / 100.0 } else { flux });
        st.fwhm = fwhm;
        st.shape = shape;
        r.stars.push(st);
        if i % 6 == 0 {
            r.add_star(x + 9.3, y - 4.1, flux * 0.3, fwhm, PsfShape::Gaussian); // neighbour inside the annulus
        }
        if i % 8 == 0 {
            r.hot_pixels.push((x as i32 + 3, y as i32 - 2, 20000));
        }
        let mut f = r.render(None);
        if i % 5 == 1 {
            f.pedestal = rng.next_range(50, 300) as u16;
        }
        if i % 9 == 2 {
            f.subframe = IntRect::new(35, 25, 50, 50);
        }
        let (xi, yi) = (x as i32, y as i32);
        let finds = vec![
            req(15, xi, yi, Centroid, 1.5, 20.0, 0),
            req(15, xi + 6, yi - 5, Centroid, 1.5, 20.0, 0),
            req(15, xi, yi, Peak, 1.5, 20.0, 0),
            req(7, xi - 2, yi + 1, Centroid, 1.5, 20.0, 0),
            req(15, xi, yi, Centroid, 1.5, 3.0, 0),
            req(15, xi, yi, Centroid, 1.5, 20.0, r.saturation.min(full)),
            req(15, xi, yi, Centroid, 1.5, 20.0, r.saturation / 2),
            req(15, 3, 3, Centroid, 1.5, 20.0, 0),     // corner
            req(15, -40, -40, Centroid, 1.5, 20.0, 0), // invalid -> error
            req(10, 15, 80, Centroid, 0.1, 20.0, 0),   // background only
        ];
        cases.push(Case {
            name: format!("star{i}"),
            frame: f,
            finds,
        });
    }

    // hot pixel only, pure noise, flat field
    let mut hp = StarFieldRenderer::new(80, 80);
    hp.seed = 1;
    hp.hot_pixels.push((40, 40, 30000));
    cases.push(Case {
        name: "hotpixel".into(),
        frame: hp.render(None),
        finds: vec![req(15, 40, 40, StarFindMode::Centroid, 1.5, 20.0, 0)],
    });
    let mut noise = StarFieldRenderer::new(80, 80);
    noise.seed = 2;
    noise.read_noise = 25.0;
    cases.push(Case {
        name: "noise".into(),
        frame: noise.render(None),
        finds: vec![
            req(15, 40, 40, StarFindMode::Centroid, 1.5, 20.0, 0),
            req(15, 20, 60, StarFindMode::Centroid, 1.5, 20.0, 0),
        ],
    });
    let mut flat = GuideFrame::new(80, 80);
    flat.pixels.fill(1234);
    cases.push(Case {
        name: "flat".into(),
        frame: flat,
        finds: vec![req(15, 40, 40, StarFindMode::Centroid, 1.5, 20.0, 0)],
    });
    cases
}

fn num(e: &Value, name: &str) -> f64 {
    match &e[name] {
        Value::String(s) => s.parse().unwrap_or_else(|_| panic!("{name}: {s}")),
        v => v.as_f64().unwrap_or_else(|| panic!("{name}: {v}")),
    }
}

fn rel(a: f64, b: f64) -> f64 {
    #[allow(clippy::float_cmp, reason = "exact equality first, as in the C# test")]
    if a == b || (a.is_nan() && b.is_nan()) {
        return 0.0;
    }
    (a - b).abs() / a.abs().max(b.abs())
}

#[test]
fn star_find_matches_phd2() {
    let Some(h) = Harness::setup() else {
        eprintln!("skipped: PHD2_PARITY_CLI not set");
        return;
    };
    let cases = build_find_cases();
    let mut job = String::new();
    for c in &cases {
        job.push_str(&image_line(&h.write_raw(&c.frame, &c.name), &c.frame));
        job.push('\n');
        for q in &c.finds {
            let _ = writeln!(
                job,
                "find {} {} {} {} {} {} {}",
                q.sr,
                q.x,
                q.y,
                i32::from(q.mode == StarFindMode::Peak),
                q.min_hfd,
                q.max_hfd,
                q.max_adu
            );
        }
    }

    let output: Vec<Value> = h
        .run_cli(&job)
        .into_iter()
        .filter(|e| e["cmd"] == "find")
        .collect();
    let (mut k, mut n, mut found) = (0usize, 0, 0);
    let (mut max_pos, mut max_rel_mass, mut max_rel_snr, mut max_rel_hfd) =
        (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut codes: BTreeMap<i32, (StarFindResult, i32)> = BTreeMap::new();
    for c in &cases {
        for q in &c.finds {
            let e = &output[k];
            k += 1;
            let mut s = Star::new();
            let ok = s.find(
                &c.frame, q.sr, q.x, q.y, q.mode, q.min_hfd, q.max_hfd, q.max_adu,
            );
            let ctx = format!("{} {q:?}", c.name);
            assert_eq!(ok, e["found"].as_bool().unwrap(), "{ctx}");
            assert_eq!(
                s.last_find_result as i64,
                e["result"].as_i64().unwrap(),
                "{ctx}"
            );
            let (px, py) = (num(e, "x"), num(e, "y"));
            let dpos = (s.x() - px).abs().max((s.y() - py).abs());
            assert!(dpos < CENTROID_TOL, "{ctx}: dpos {dpos}");
            let rm = rel(s.mass, num(e, "mass"));
            let rs = rel(s.snr, num(e, "snr"));
            let rh = rel(s.hfd, num(e, "hfd"));
            assert!(rm < REL_TOL, "{ctx}: mass {rm}");
            assert!(rs < REL_TOL, "{ctx}: snr {rs}");
            assert!(rh < REL_TOL, "{ctx}: hfd {rh}");
            assert_eq!(
                i64::from(s.peak_value),
                e["peak"].as_i64().unwrap(),
                "{ctx}"
            );
            max_pos = max_pos.max(dpos);
            max_rel_mass = max_rel_mass.max(rm);
            max_rel_snr = max_rel_snr.max(rs);
            max_rel_hfd = max_rel_hfd.max(rh);
            codes
                .entry(s.last_find_result as i32)
                .or_insert((s.last_find_result, 0))
                .1 += 1;
            n += 1;
            if ok {
                found += 1;
            }
        }
    }

    println!(
        "Star::find parity: {n} finds on {} frames ({found} found)",
        cases.len()
    );
    println!(
        "  result codes: {}",
        codes
            .values()
            .map(|(r, c)| format!("{r:?}={c}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!(
        "  max |dpos| = {max_pos:E} px, max rel diff mass = {max_rel_mass:E}, SNR = {max_rel_snr:E}, HFD = {max_rel_hfd:E}"
    );
    for want in [
        StarFindResult::Ok,
        StarFindResult::Saturated,
        StarFindResult::LowSnr,
        StarFindResult::LowMass,
        StarFindResult::LowHfd,
        StarFindResult::HighHfd,
        StarFindResult::Error,
    ] {
        assert!(
            codes.contains_key(&(want as i32)),
            "no case produced {want:?}"
        );
    }
}

struct AfCase {
    name: String,
    frame: GuideFrame,
    edge: i32,
    roi: IntRect,
    max_stars: i32,
    downsample: i32,
    scale: f64,
    sat_adu: u16,
}

fn build_auto_find_cases() -> Vec<AfCase> {
    let mut list = Vec::new();
    let mut rng = DotnetRandom::new(77);
    for i in 0..16 {
        let (w, h) = (480, 360);
        let mut r = StarFieldRenderer::new(w, h);
        r.seed = 900 + i;
        r.background = 100.0 + rng.next_double() * 300.0;
        r.read_noise = 3.0 + rng.next_double() * 10.0;
        r.saturation = if i % 3 == 0 { 40000 } else { 65535 };
        r.bits_per_pixel = if i % 5 == 4 { 12 } else { 16 };
        if r.bits_per_pixel == 12 {
            r.saturation = 4095;
        }
        let n_stars = 3 + rng.next_max(25);
        for s in 0..n_stars {
            let mut flux =
                (2000f64.ln() + rng.next_double() * (3_000_000f64.ln() - 2000f64.ln())).exp();
            if r.bits_per_pixel == 12 {
                flux /= 16.0;
            }
            let x = 10.0 + rng.next_double() * f64::from(w - 20);
            let y = 10.0 + rng.next_double() * f64::from(h - 20);
            let mut st = SyntheticStar::new(x, y, flux);
            st.fwhm = 1.8 + rng.next_double() * 3.5;
            st.shape = if s % 4 == 0 {
                PsfShape::Moffat
            } else {
                PsfShape::Gaussian
            };
            r.stars.push(st);
        }

        for _ in 0..30 {
            let hx = rng.next_max(w);
            let hy = rng.next_max(h);
            let v = rng.next_range(2000, i32::from(r.saturation));
            r.hot_pixels.push((hx, hy, v as u16));
        }
        let mut f = r.render(None);
        if i % 4 == 1 {
            f.pedestal = 150;
        }
        list.push(AfCase {
            name: format!("af{i}"),
            frame: f,
            edge: if i % 3 == 2 { 25 } else { 0 },
            roi: if i % 7 == 3 {
                IntRect::new(100, 60, 300, 250)
            } else {
                IntRect::EMPTY
            },
            max_stars: if i % 6 == 5 { 1 } else { 12 },
            downsample: if i % 4 == 2 {
                0
            } else if i % 4 == 3 {
                2
            } else {
                1
            },
            scale: if i % 2 == 0 { 0.5 } else { 1.3 },
            sat_adu: if i % 5 == 1 { 38000 } else { 0 },
        });
    }
    list
}

#[test]
fn auto_find_matches_phd2() {
    let Some(h) = Harness::setup() else {
        eprintln!("skipped: PHD2_PARITY_CLI not set");
        return;
    };
    let cases = build_auto_find_cases();
    let mut job = String::new();
    for c in &cases {
        job.push_str(&image_line(&h.write_raw(&c.frame, &c.name), &c.frame));
        job.push('\n');
        let _ = writeln!(
            job,
            "autofind {} 15 {} {} {} {} {} {} {} 1.5 20 6 {} {}",
            c.edge,
            c.roi.x,
            c.roi.y,
            c.roi.width,
            c.roi.height,
            c.max_stars,
            c.downsample,
            c.scale,
            i32::from(c.sat_adu > 0),
            c.sat_adu
        );
    }

    let output: Vec<Value> = h
        .run_cli(&job)
        .into_iter()
        .filter(|e| e["cmd"] == "autofind")
        .collect();
    let (mut same_primary, mut total_stars) = (0usize, 0usize);
    let (mut max_pos, mut max_rel) = (0.0f64, 0.0f64);
    for (i, c) in cases.iter().enumerate() {
        let e = &output[i];
        let o = StarFinderOptions {
            auto_find_scoring: false,
            auto_find_downsample: c.downsample,
            pixel_scale: c.scale,
            saturation_adu: c.sat_adu,
            ..StarFinderOptions::default()
        };
        let mut d = AutoFindDiagnostics::default();
        let stars =
            GuideStar::auto_find(&c.frame, c.edge, 15, c.roi, c.max_stars, &o, Some(&mut d));
        let found = e["found"].as_bool().unwrap();
        assert_eq!(!stars.is_empty(), found, "{}", c.name);
        if !found {
            continue;
        }
        assert!(
            (d.primary_peak.x - num(e, "x")).abs() < f64::EPSILON,
            "{}",
            c.name
        );
        assert!(
            (d.primary_peak.y - num(e, "y")).abs() < f64::EPSILON,
            "{}",
            c.name
        );
        same_primary += 1;
        let ps = e["stars"].as_array().unwrap();
        assert_eq!(stars.len(), ps.len(), "{}", c.name);
        for (k, p) in ps.iter().enumerate() {
            let ctx = format!("{} star {k}", c.name);
            let dp = (stars[k].x() - num(p, "x"))
                .abs()
                .max((stars[k].y() - num(p, "y")).abs());
            assert!(dp < CENTROID_TOL, "{ctx}: dpos {dp}");
            let mut r = rel(stars[k].snr, num(p, "snr")).max(rel(stars[k].mass, num(p, "mass")));
            r = r.max(rel(stars[k].hfd, num(p, "hfd")));
            assert!(r < REL_TOL, "{ctx}: rel {r}");
            assert_eq!(
                stars[k].last_find_result as i64,
                p["result"].as_i64().unwrap(),
                "{ctx}"
            );
            assert!(
                (stars[k].offset_from_primary.x - num(p, "ofsx")).abs() <= CENTROID_TOL,
                "{ctx}"
            );
            assert!(
                (stars[k].offset_from_primary.y - num(p, "ofsy")).abs() <= CENTROID_TOL,
                "{ctx}"
            );
            max_pos = max_pos.max(dp);
            max_rel = max_rel.max(r);
            total_stars += 1;
        }
    }

    println!(
        "AutoFind parity: {} fields, same primary in {same_primary} found fields, {total_stars} list stars, max |dpos| = {max_pos:E} px, max rel diff = {max_rel:E}",
        cases.len()
    );
    assert!(same_primary > cases.len() / 2);
}
