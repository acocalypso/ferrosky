// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shared deterministic FITS corpus and its geometric truth.

#![allow(
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "pixel indices of small test frames"
)]

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;
use ferrosky_platesolve::{Geometry, ScaleRange, SolveHint, SolveOptions, Wcs};
use serde_json::Value;

fn testdata() -> PathBuf {
    std::env::var_os("FERROSKY_SOLVE_FIXTURES").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/solve"),
        PathBuf::from,
    )
}

/// One reference field from `fields.json`.
pub(super) struct Field {
    pub(super) name: String,
    pub(super) stars: Vec<[f64; 3]>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) crval: [f64; 2],
    crpix: [f64; 2],
    cd: [[f64; 2]; 2],
    pub(super) scale: f64,
    fwhm: f64,
    seed: u64,
}

fn number(value: &Value) -> f64 {
    value.as_f64().expect("number")
}

fn pair(value: &Value) -> [f64; 2] {
    [number(&value[0]), number(&value[1])]
}

pub(super) fn fields() -> Vec<Field> {
    let root = testdata();
    let index: Value =
        serde_json::from_slice(&std::fs::read(root.join("fields.json")).expect("fields.json"))
            .expect("valid fields.json");
    index["fields"]
        .as_array()
        .expect("fields")
        .iter()
        .map(|field| {
            let stars = std::fs::read_to_string(root.join(field["stars"].as_str().expect("path")))
                .expect("star list")
                .lines()
                .skip(1)
                .map(|line| {
                    let mut values = line.split(',').map(|value| value.parse().expect("star"));
                    std::array::from_fn(|_| values.next().expect("column"))
                })
                .collect();
            Field {
                name: field["name"].as_str().expect("name").to_owned(),
                stars,
                width: u32::try_from(field["width"].as_u64().expect("width")).expect("width"),
                height: u32::try_from(field["height"].as_u64().expect("height")).expect("height"),
                crval: pair(&field["crval"]),
                crpix: pair(&field["crpix"]),
                cd: [pair(&field["cd"][0]), pair(&field["cd"][1])],
                scale: number(&field["scaleArcsecPerPx"]),
                fwhm: number(&field["fwhmPx"]),
                seed: field["seed"].as_u64().expect("seed"),
            }
        })
        .collect()
}

impl Field {
    /// Mount-like J2000 pointing with a 5 degree radius and the same calibrated FOV for each solver.
    pub(super) fn hinted_options(&self) -> SolveOptions {
        let center = Equatorial {
            ra: Angle::from_deg(self.crval[0] + 0.4 / self.crval[1].to_radians().cos().max(0.1))
                .wrap_0_360(),
            dec: Angle::from_deg(self.crval[1]),
            epoch: Epoch::J2000,
        };
        SolveOptions {
            hint: Some(SolveHint {
                center,
                radius: Angle::from_deg(5.0),
            }),
            field_height: Some(Angle::from_arcsec(f64::from(self.height) * self.scale)),
            field_width: Some(Angle::from_arcsec(f64::from(self.width) * self.scale)),
            scale: Some(ScaleRange {
                minimum_arcsec: self.scale * 0.9,
                maximum_arcsec: self.scale * 1.1,
            }),
            ..SolveOptions::default()
        }
    }

    /// The truth as a FITS header, parsed by the same code that reads solver output.
    pub(super) fn truth(&self) -> Geometry {
        let mut header = String::new();
        let cards = [
            "SIMPLE  =                    T".to_owned(),
            "BITPIX  =                   16".to_owned(),
            "NAXIS   =                    2".to_owned(),
            format!("NAXIS1  = {:>20}", self.width),
            format!("NAXIS2  = {:>20}", self.height),
            "CTYPE1  = 'RA---TAN'".to_owned(),
            "CTYPE2  = 'DEC--TAN'".to_owned(),
            format!("CRVAL1  = {:>20.12E}", self.crval[0]),
            format!("CRVAL2  = {:>20.12E}", self.crval[1]),
            format!("CRPIX1  = {:>20.12E}", self.crpix[0]),
            format!("CRPIX2  = {:>20.12E}", self.crpix[1]),
            format!("CD1_1   = {:>20.12E}", self.cd[0][0]),
            format!("CD1_2   = {:>20.12E}", self.cd[0][1]),
            format!("CD2_1   = {:>20.12E}", self.cd[1][0]),
            format!("CD2_2   = {:>20.12E}", self.cd[1][1]),
            "END".to_owned(),
        ];
        for card in cards {
            write!(header, "{card:<80}").expect("format");
        }
        Wcs::from_fits(header.as_bytes())
            .expect("truth WCS")
            .geometry(self.width, self.height)
            .expect("truth geometry")
    }

    /// One-based FITS pixel coordinates of a sky position, or none behind the tangent plane.
    pub(super) fn pixel(&self, ra: f64, dec: f64) -> Option<[f64; 2]> {
        let (sin0, cos0) = self.crval[1].to_radians().sin_cos();
        let (sin_d, cos_d) = dec.to_radians().sin_cos();
        let (sin_a, cos_a) = (ra - self.crval[0]).to_radians().sin_cos();
        let denominator = sin0 * sin_d + cos0 * cos_d * cos_a;
        if denominator <= 0.1 {
            return None;
        }
        let xi = (cos_d * sin_a / denominator).to_degrees();
        let eta = ((cos0 * sin_d - sin0 * cos_d * cos_a) / denominator).to_degrees();
        let [[a, b], [c, d]] = self.cd;
        let determinant = a * d - b * c;
        Some([
            self.crpix[0] + (d * xi - b * eta) / determinant,
            self.crpix[1] + (a * eta - c * xi) / determinant,
        ])
    }

    /// Renders Gaussian stars on a noisy sky and writes an unsigned 16-bit FITS image.
    pub(super) fn render(&self, path: &Path) {
        let (width, height) = (self.width as usize, self.height as usize);
        let background = 900.0;
        let mut image = vec![0.0_f32; width * height];
        let sigma = self.fwhm / (8.0 * 2.0_f64.ln()).sqrt();
        let radius = (4.0 * sigma).ceil() as isize;
        // Total counts: G = 10.5 peaks near 45 000 ADU at a 2.8 px FWHM, so a few-minute
        // exposure depth: stars near G = 17 are detected and the brightest saturate.
        let zero_point = 1.6e6;
        let mut random = Random::new(self.seed);
        for &[ra, dec, magnitude] in &self.stars {
            let Some([x, y]) = self.pixel(ra, dec) else {
                continue;
            };
            // Zero-based array position of the FITS pixel center.
            let (x, y) = (x - 1.0, y - 1.0);
            if x < -10.0 || y < -10.0 || x > width as f64 + 10.0 || y > height as f64 + 10.0 {
                continue;
            }
            let flux = zero_point * 10_f64.powf(-0.4 * (magnitude - 9.0));
            let peak = flux / (2.0 * std::f64::consts::PI * sigma * sigma);
            let (cx, cy) = (x.round() as isize, y.round() as isize);
            for row in (cy - radius).max(0)..=(cy + radius).min(height as isize - 1) {
                for column in (cx - radius).max(0)..=(cx + radius).min(width as isize - 1) {
                    let dx = column as f64 - x;
                    let dy = row as f64 - y;
                    let value = peak * (-(dx * dx + dy * dy) / (2.0 * sigma * sigma)).exp();
                    image[row as usize * width + column as usize] += value as f32;
                }
            }
        }
        let mut data = Vec::with_capacity(image.len() * 2);
        for value in image {
            let signal = f64::from(value) + background;
            let noisy = signal + random.gaussian() * (signal + 25.0).sqrt();
            let adu = noisy.round().clamp(0.0, 65535.0) as i32 - 32768;
            data.extend_from_slice(&(adu as i16).to_be_bytes());
        }
        let mut header = String::new();
        for card in [
            "SIMPLE  =                    T".to_owned(),
            "BITPIX  =                   16".to_owned(),
            "NAXIS   =                    2".to_owned(),
            format!("NAXIS1  = {:>20}", self.width),
            format!("NAXIS2  = {:>20}", self.height),
            "BZERO   =                32768".to_owned(),
            "BSCALE  =                    1".to_owned(),
            "END".to_owned(),
        ] {
            write!(header, "{card:<80}").expect("format");
        }
        let mut file = std::fs::File::create(path).expect("create FITS");
        file.write_all(format!("{header:<2880}").as_bytes())
            .expect("header");
        data.resize(data.len().div_ceil(2880) * 2880, 0);
        file.write_all(&data).expect("data");
    }
}

/// `SplitMix64` with Box-Muller Gaussian samples.
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x2545_f491_4f6c_dd1d))
    }

    fn uniform(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        ((z >> 11) as f64 + 0.5) / (1_u64 << 53) as f64
    }

    fn gaussian(&mut self) -> f64 {
        let (u, v) = (self.uniform(), self.uniform());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }
}

pub(super) fn separation_arcsec(a: Equatorial, b: Equatorial) -> f64 {
    // Haversine form: accurate for sub-arcsecond separations.
    let half_dec = (b.dec - a.dec).rad() / 2.0;
    let half_ra = (b.ra - a.ra).wrap_pm180().rad() / 2.0;
    let h = half_dec.sin().powi(2) + a.dec.rad().cos() * b.dec.rad().cos() * half_ra.sin().powi(2);
    Angle::from_rad(2.0 * h.clamp(0.0, 1.0).sqrt().asin()).arcsec()
}
