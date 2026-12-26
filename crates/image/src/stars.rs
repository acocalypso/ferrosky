// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Background-subtracted aperture photometry for raw image frames.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use ferrosky_core::frame::{RawFrame, SensorType};
use rayon::prelude::*;

use crate::ImageError;

pub(crate) const BIN_THRESHOLD: usize = 16_000_000;
pub(crate) const MAX_PIXELS: usize = 256 * 1024 * 1024;
const TILE_SIDE: usize = 64;
const MAX_PEAKS: usize = 8192;
pub(crate) const MAX_STARS: usize = 4096;
const SKY_RADIUS: usize = 15;
const RADIAL_SUBDIVISIONS: usize = 4;
const RADIAL_BINS: usize = (SKY_RADIUS + 2) * RADIAL_SUBDIVISIONS;

/// Measured position and shape of one unsaturated star.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Star {
    /// Subpixel centroid measured from the center of the first image column.
    pub x: f64,
    /// Subpixel centroid measured from the center of the first image row.
    pub y: f64,
    /// Radius containing half the background-subtracted aperture flux, in pixels.
    pub hfr_px: f64,
    /// Geometric mean of the two principal-axis half-maximum widths, in pixels.
    pub fwhm_px: f64,
    /// Ellipse eccentricity derived from flux-weighted second moments.
    pub eccentricity: f64,
    /// Background-subtracted aperture flux in input pixel units.
    pub flux: f64,
}

/// Detected stars from brightest to faintest aperture flux.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StarAnalysis {
    /// Up to 4096 isolated, unsaturated detections.
    pub stars: Vec<Star>,
}

impl StarAnalysis {
    /// Median half-flux radius, or none when the image contains no valid stars.
    #[must_use]
    pub fn median_hfr_px(&self) -> Option<f64> {
        self.median(|star| star.hfr_px)
    }

    /// Median full width at half maximum, or none without valid stars.
    #[must_use]
    pub fn median_fwhm_px(&self) -> Option<f64> {
        self.median(|star| star.fwhm_px)
    }

    /// Median eccentricity, or none without valid stars.
    #[must_use]
    pub fn median_eccentricity(&self) -> Option<f64> {
        self.median(|star| star.eccentricity)
    }

    fn median(&self, value: impl Fn(&Star) -> f64) -> Option<f64> {
        if self.stars.is_empty() {
            return None;
        }
        let mut values = self.stars.iter().map(value).collect::<Vec<_>>();
        Some(median(&mut values))
    }
}

/// Finds stars in row-major unsigned sensor samples, in the original frame's pixel units.
///
/// Isolated hot pixels and saturated peaks are discarded. Images over 16 MP are measured
/// in a 2×2 binned copy, dropping an incomplete final row or column. Work on highly structured
/// or noisy frames is bounded by retaining at most 8192 candidate peaks for photometry.
/// `bit_depth` supplies the nominal saturation level for unscaled samples. The detector also
/// accepts ADC values shifted into a 16-bit container. Call from a blocking context.
/// Images beyond 256 Mi pixels are rejected before allocating a binned copy.
pub fn detect_stars(
    pixels: &[u16],
    width: u32,
    height: u32,
    bit_depth: u8,
) -> Result<StarAnalysis, ImageError> {
    detect(pixels, width, height, bit_depth, false)
}

/// Measures stars in a captured frame using a 2×2 luminance sample for Bayer and other CFA sensors.
///
/// The binned positions and sizes are reported in the original frame's pixel units.
pub fn detect_frame(frame: &RawFrame) -> Result<StarAnalysis, ImageError> {
    let mosaic = !matches!(
        frame.sensor_type,
        SensorType::Monochrome | SensorType::Color
    );
    detect(
        &frame.pixels,
        frame.width,
        frame.height,
        frame.bit_depth,
        mosaic,
    )
}

fn detect(
    pixels: &[u16],
    width: u32,
    height: u32,
    bit_depth: u8,
    mosaic: bool,
) -> Result<StarAnalysis, ImageError> {
    let (width, height) = (width as usize, height as usize);
    if width == 0
        || height == 0
        || width.checked_mul(height) != Some(pixels.len())
        || pixels.len() > MAX_PIXELS
        || !(1..=16).contains(&bit_depth)
    {
        return Err(ImageError::Dimensions);
    }
    let saturation = saturation(pixels, bit_depth);
    if (mosaic || pixels.len() > BIN_THRESHOLD) && width >= 16 && height >= 16 {
        let binned = bin_2x2(pixels, width, height, saturation);
        return Ok(analyze(
            Plane {
                pixels: &binned,
                width: width / 2,
                height: height / 2,
                saturation,
            },
            2.0,
        ));
    }
    Ok(analyze(
        Plane {
            pixels,
            width,
            height,
            saturation,
        },
        1.0,
    ))
}

pub(crate) fn saturation(pixels: &[u16], bit_depth: u8) -> u16 {
    let nominal = ((1u32 << bit_depth) - 1) as u16;
    if bit_depth == 16 {
        return nominal;
    }
    let maximum = pixels.iter().copied().max().unwrap_or_default();
    if maximum <= nominal {
        nominal
    } else {
        let shifted = nominal << (16 - bit_depth);
        if maximum <= shifted {
            shifted
        } else {
            u16::MAX
        }
    }
}

fn bin_2x2(pixels: &[u16], width: usize, height: usize, saturation: u16) -> Vec<u16> {
    let half = width / 2;
    let mut binned = vec![0; half * (height / 2)];
    binned
        .par_chunks_exact_mut(half)
        .enumerate()
        .for_each(|(y, row)| {
            let y0 = 2 * y * width;
            let y1 = y0 + width;
            for (x, value) in row.iter_mut().enumerate() {
                let x = 2 * x;
                let block = [
                    pixels[y0 + x],
                    pixels[y0 + x + 1],
                    pixels[y1 + x],
                    pixels[y1 + x + 1],
                ];
                *value = if block.iter().any(|pixel| *pixel >= saturation) {
                    saturation
                } else {
                    ((block.into_iter().map(u32::from).sum::<u32>() + 2) / 4) as u16
                };
            }
        });
    binned
}

#[derive(Clone, Copy)]
struct Plane<'a> {
    pixels: &'a [u16],
    width: usize,
    height: usize,
    saturation: u16,
}

impl Plane<'_> {
    fn value(self, x: usize, y: usize) -> u16 {
        self.pixels[y * self.width + x]
    }

    fn interpolated(self, x: f64, y: f64) -> f64 {
        let (left, top) = (x as usize, y as usize);
        let (u, v) = (x - left as f64, y - top as f64);
        let upper =
            f64::from(self.value(left, top)) * (1.0 - u) + f64::from(self.value(left + 1, top)) * u;
        let lower = f64::from(self.value(left, top + 1)) * (1.0 - u)
            + f64::from(self.value(left + 1, top + 1)) * u;
        upper * (1.0 - v) + lower * v
    }
}

#[derive(Clone, Copy)]
struct Bounds {
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
}

#[derive(Clone, Copy)]
struct Sky {
    center_x: f64,
    center_y: f64,
    level: f64,
    x_gradient: f64,
    y_gradient: f64,
    noise: f64,
}

impl Sky {
    fn at(self, x: f64, y: f64) -> f64 {
        self.level + self.x_gradient * (x - self.center_x) + self.y_gradient * (y - self.center_y)
    }

    fn flux(self, x: usize, y: usize, value: u16) -> f64 {
        f64::from(value) - self.at(x as f64, y as f64)
    }
}

fn estimate_sky(plane: Plane<'_>, bounds: Bounds, stride: usize, work: &mut Vec<f64>) -> Sky {
    let center_x = (bounds.left + bounds.right) as f64 / 2.0;
    let center_y = (bounds.top + bounds.bottom) as f64 / 2.0;
    let x_span = (bounds.right - bounds.left).max(1) as f64;
    let y_span = (bounds.bottom - bounds.top).max(1) as f64;
    let mut vertical = |x| {
        work.clear();
        work.extend((bounds.top..=bounds.bottom).map(|y| f64::from(plane.value(x, y))));
        median(work)
    };
    let x_gradient = (vertical(bounds.right) - vertical(bounds.left)) / x_span;
    let mut horizontal = |y| {
        work.clear();
        work.extend((bounds.left..=bounds.right).map(|x| f64::from(plane.value(x, y))));
        median(work)
    };
    let y_gradient = (horizontal(bounds.bottom) - horizontal(bounds.top)) / y_span;
    let mut sky = Sky {
        center_x,
        center_y,
        level: 0.0,
        x_gradient,
        y_gradient,
        noise: 0.0,
    };
    work.clear();
    for y in (bounds.top..=bounds.bottom).step_by(stride) {
        for x in (bounds.left..=bounds.right).step_by(stride) {
            work.push(sky.flux(x, y, plane.value(x, y)));
        }
    }
    sky.level = median(work);
    for value in &mut *work {
        *value = (*value - sky.level).abs();
    }
    sky.noise = median(work) * 1.4826;
    sky
}

pub(crate) fn median(values: &mut [f64]) -> f64 {
    let mid = values.len() / 2;
    let odd = !values.len().is_multiple_of(2);
    let (smaller, &mut middle, _) = values.select_nth_unstable_by(mid, f64::total_cmp);
    if odd {
        middle
    } else {
        let lower = smaller.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        f64::midpoint(lower, middle)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Peak {
    contrast: u16,
    x: usize,
    y: usize,
}

fn candidates(plane: Plane<'_>, work: &mut Vec<f64>) -> BinaryHeap<Reverse<Peak>> {
    let mut peaks = BinaryHeap::<Reverse<Peak>>::new();
    for top in (0..plane.height).step_by(TILE_SIDE) {
        for left in (0..plane.width).step_by(TILE_SIDE) {
            let bounds = Bounds {
                left,
                right: (left + TILE_SIDE).min(plane.width) - 1,
                top,
                bottom: (top + TILE_SIDE).min(plane.height) - 1,
            };
            let sky = estimate_sky(plane, bounds, 4, work);
            let limit = (5.0 * sky.noise).max(4.0);
            for y in top.max(3)..=bounds.bottom.min(plane.height - 4) {
                let mut threshold = sky.at(left.max(3) as f64, y as f64) + limit;
                for x in left.max(3)..=bounds.right.min(plane.width - 4) {
                    let center = plane.value(x, y);
                    if center < plane.saturation
                        && f64::from(center) > threshold
                        && is_peak(plane, x, y, center, threshold - limit)
                    {
                        let contrast = (f64::from(center) - threshold + limit).max(0.0) as u16;
                        let peak = Reverse(Peak { contrast, x, y });
                        if peaks.len() < MAX_PEAKS {
                            peaks.push(peak);
                        } else if let Some(mut weakest) = peaks.peek_mut()
                            && peak < *weakest
                        {
                            *weakest = peak;
                        }
                    }
                    threshold += sky.x_gradient;
                }
            }
        }
    }
    peaks
}

fn is_peak(plane: Plane<'_>, x: usize, y: usize, center: u16, sky: f64) -> bool {
    let min_wing = sky + 0.08 * (f64::from(center) - sky);
    let mut support = 0;
    for ny in y - 1..=y + 1 {
        for nx in x - 1..=x + 1 {
            if (nx, ny) == (x, y) {
                continue;
            }
            let neighbor = plane.value(nx, ny);
            // A tied plateau contributes at most its leading pixel in each neighborhood.
            if neighbor > center || (neighbor == center && (ny, nx) < (y, x)) {
                return false;
            }
            support += usize::from(f64::from(neighbor) > min_wing);
        }
    }
    support >= 3
}

fn analyze(plane: Plane<'_>, scale: f64) -> StarAnalysis {
    if plane.width < 8 || plane.height < 8 {
        return StarAnalysis::default();
    }
    let mut work = Vec::with_capacity(256);
    let candidates = candidates(plane, &mut work);
    let mut stars = Vec::<Star>::new();
    let pixel_offset = (scale - 1.0) / 2.0;
    for Reverse(peak) in candidates.into_sorted_vec() {
        let (x, y) = (
            peak.x as f64 * scale + pixel_offset,
            peak.y as f64 * scale + pixel_offset,
        );
        if overlapping_peak(&stars, x, y, scale) {
            continue;
        }
        if let Some(mut star) = measure(plane, peak, &mut work) {
            star.x = star.x * scale + pixel_offset;
            star.y = star.y * scale + pixel_offset;
            star.fwhm_px *= scale;
            star.hfr_px *= scale;
            star.flux *= scale * scale;
            if !overlapping_peak(&stars, star.x, star.y, scale) {
                stars.push(star);
                if stars.len() == MAX_STARS {
                    break;
                }
            }
        }
    }
    stars.sort_unstable_by(|a, b| b.flux.total_cmp(&a.flux));
    StarAnalysis { stars }
}

fn overlapping_peak(stars: &[Star], x: f64, y: f64, scale: f64) -> bool {
    stars.iter().any(|star| {
        let separation = (star.fwhm_px / 2.0).max(2.0 * scale);
        (star.x - x).powi(2) + (star.y - y).powi(2) < separation.powi(2)
    })
}

struct Aperture {
    peak: Peak,
    sky: Sky,
    radius: usize,
    flux_floor: f64,
    peak_flux: f64,
}

impl Aperture {
    fn new(plane: Plane<'_>, peak: Peak, work: &mut Vec<f64>) -> Option<Self> {
        let outer = SKY_RADIUS
            .min(peak.x)
            .min(peak.y)
            .min(plane.width - 1 - peak.x)
            .min(plane.height - 1 - peak.y);
        if outer < 4 {
            return None;
        }
        let bounds = Bounds {
            left: peak.x - outer,
            right: peak.x + outer,
            top: peak.y - outer,
            bottom: peak.y + outer,
        };
        let sky = estimate_sky(plane, bounds, 2, work);
        let peak_flux = sky.flux(peak.x, peak.y, plane.value(peak.x, peak.y));
        if peak_flux <= (4.0 * sky.noise).max(4.0) {
            return None;
        }
        let shoulder = (3.0 * sky.noise).max(peak_flux * 0.12);
        let mut radius = 3;
        for r in 1..outer {
            if [
                (peak.x - r, peak.y),
                (peak.x + r, peak.y),
                (peak.x, peak.y - r),
                (peak.x, peak.y + r),
            ]
            .into_iter()
            .all(|(x, y)| sky.flux(x, y, plane.value(x, y)) < shoulder)
            {
                break;
            }
            radius = radius.max(2 * r + 1);
        }
        Some(Self {
            peak,
            sky,
            radius: radius.min(outer - 1),
            flux_floor: (2.0 * sky.noise).max(peak_flux * 0.01),
            peak_flux,
        })
    }

    fn samples<'a>(&'a self, plane: Plane<'a>) -> impl Iterator<Item = (f64, f64, f64, bool)> + 'a {
        let r = self.radius as isize;
        (-r..=r).flat_map(move |dy| {
            (-r..=r).filter_map(move |dx| {
                if dx * dx + dy * dy > r * r {
                    return None;
                }
                let x = (self.peak.x as isize + dx) as usize;
                let y = (self.peak.y as isize + dy) as usize;
                let value = plane.value(x, y);
                let flux = self.sky.flux(x, y, value);
                (flux > self.flux_floor).then_some((
                    dx as f64,
                    dy as f64,
                    flux,
                    value >= plane.saturation,
                ))
            })
        })
    }
}

#[derive(Default)]
struct Moments {
    flux: f64,
    x: f64,
    y: f64,
    xx: f64,
    yy: f64,
    xy: f64,
}

fn measure(plane: Plane<'_>, peak: Peak, work: &mut Vec<f64>) -> Option<Star> {
    let aperture = Aperture::new(plane, peak, work)?;
    let mut model = Moments::default();
    let mut active = 0;
    for (x, y, flux, saturated) in aperture.samples(plane) {
        if saturated {
            return None;
        }
        active += 1;
        model.flux += flux;
        model.x += flux * x;
        model.y += flux * y;
        model.xx += flux * x * x;
        model.yy += flux * y * y;
        model.xy += flux * x * y;
    }
    if active < 5 {
        return None;
    }
    let (x, y) = (model.x / model.flux, model.y / model.flux);
    if x.hypot(y) > (aperture.radius as f64).min(4.0) / 2.0 {
        return None;
    }
    let xx = model.xx / model.flux - x * x;
    let yy = model.yy / model.flux - y * y;
    let xy = model.xy / model.flux - x * y;
    let spread = (xx - yy).hypot(2.0 * xy);
    let major = (xx + yy + spread) / 2.0;
    let minor = (xx + yy - spread) / 2.0;
    if minor < 0.15 || !major.is_finite() || minor / major < 0.04 {
        return None;
    }
    let eccentricity = (1.0 - minor / major).clamp(0.0, 1.0).sqrt();
    let theta = (2.0 * xy).atan2(xx - yy) / 2.0;
    let (sin, cos) = theta.sin_cos();
    let center = (peak.x as f64 + x, peak.y as f64 + y);
    let fwhm_major = half_max_width(plane, &aperture, center, (cos, sin))?;
    let fwhm_minor = half_max_width(plane, &aperture, center, (-sin, cos))?;
    let hfr_px = half_flux_radius(plane, &aperture, (x, y), model.flux)?;
    Some(Star {
        x: center.0,
        y: center.1,
        hfr_px,
        fwhm_px: (fwhm_major * fwhm_minor).sqrt(),
        eccentricity,
        flux: model.flux,
    })
}

fn half_flux_radius(
    plane: Plane<'_>,
    aperture: &Aperture,
    center: (f64, f64),
    total_flux: f64,
) -> Option<f64> {
    let mut rings = [0.0; RADIAL_BINS];
    for (x, y, flux, _) in aperture.samples(plane) {
        let radius = (x - center.0).hypot(y - center.1);
        let bin = ((radius * RADIAL_SUBDIVISIONS as f64) as usize).min(RADIAL_BINS - 1);
        rings[bin] += flux;
    }
    let half = total_flux / 2.0;
    let mut accumulated = 0.0;
    for (radius, flux) in rings.into_iter().enumerate() {
        if flux > 0.0 && accumulated + flux >= half {
            let fraction = (half - accumulated) / flux;
            return Some((radius as f64 + fraction) / RADIAL_SUBDIVISIONS as f64);
        }
        accumulated += flux;
    }
    None
}

fn half_max_width(
    plane: Plane<'_>,
    aperture: &Aperture,
    (center_x, center_y): (f64, f64),
    (dx, dy): (f64, f64),
) -> Option<f64> {
    let center_flux = plane.interpolated(center_x, center_y) - aperture.sky.at(center_x, center_y);
    let peak = aperture.peak_flux.max(center_flux);
    let half = peak / 2.0;
    let cross = |sign: f64| {
        let mut previous = peak;
        let scale = RADIAL_SUBDIVISIONS as f64;
        for step in 1..=aperture.radius * RADIAL_SUBDIVISIONS {
            let radius = step as f64 / scale;
            let (x, y) = (center_x + sign * radius * dx, center_y + sign * radius * dy);
            if x < 0.0 || y < 0.0 || x >= (plane.width - 1) as f64 || y >= (plane.height - 1) as f64
            {
                return None;
            }
            let flux = plane.interpolated(x, y) - aperture.sky.at(x, y);
            if flux <= half {
                return Some(radius - (half - flux) / (previous - flux) / scale);
            }
            previous = flux;
        }
        None
    };
    Some(cross(-1.0)? + cross(1.0)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    struct Gaussian {
        x: f64,
        y: f64,
        sigma_x: f64,
        sigma_y: f64,
        peak: f64,
    }

    fn field(width: usize, height: usize, profiles: &[Gaussian], noise: bool) -> Vec<u16> {
        let mut random = 131_u32;
        (0..height)
            .flat_map(move |y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = if noise {
                    f64::from((random >> 24) % 25) - 12.0
                } else {
                    0.0
                };
                let sky = 640.0 + 2.8 * x as f64 + 0.9 * y as f64;
                let flux = profiles
                    .iter()
                    .map(|star| {
                        let dx = (x as f64 - star.x) / star.sigma_x;
                        let dy = (y as f64 - star.y) / star.sigma_y;
                        star.peak * (-0.5 * (dx * dx + dy * dy)).exp()
                    })
                    .sum::<f64>();
                (sky + noise + flux).round() as u16
            })
            .collect()
    }

    #[test]
    fn measures_half_flux_and_half_maximum_on_a_sloped_noisy_field() {
        let profile = Gaussian {
            x: 28.35,
            y: 37.65,
            sigma_x: 2.0,
            sigma_y: 2.0,
            peak: 4_000.0,
        };
        let pixels = field(84, 91, &[profile], true);
        let analysis = detect_stars(&pixels, 84, 91, 16).unwrap();
        assert_eq!(analysis.stars.len(), 1, "{:?}", analysis.stars);
        let star = analysis.stars[0];
        assert!((star.x - profile.x).abs() < 0.12, "{star:?}");
        assert!((star.y - profile.y).abs() < 0.12, "{star:?}");
        let sigma_hwhm = (2.0 * std::f64::consts::LN_2).sqrt();
        assert!((star.hfr_px - 2.0 * sigma_hwhm).abs() < 0.25, "{star:?}");
        assert!((star.fwhm_px - 4.0 * sigma_hwhm).abs() < 0.30, "{star:?}");
        assert!(star.eccentricity < 0.15, "{star:?}");
        assert_eq!(analysis.median_hfr_px(), Some(star.hfr_px));
    }

    #[test]
    fn separates_peaks_and_measures_ellipticity() {
        let weak = Gaussian {
            x: 75.3,
            y: 66.7,
            sigma_x: 1.6,
            sigma_y: 1.6,
            peak: 1_200.0,
        };
        let broad = Gaussian {
            x: 36.1,
            y: 27.1,
            sigma_x: 3.2,
            sigma_y: 2.0,
            peak: 3_500.0,
        };
        let pixels = field(94, 99, &[weak, broad], true);
        let analysis = detect_stars(&pixels, 94, 99, 16).unwrap();
        assert_eq!(analysis.stars.len(), 2, "{:?}", analysis.stars);
        let star = analysis.stars[0];
        let eccentricity = (1.0 - (2.0_f64 / 3.2).powi(2)).sqrt();
        assert!((star.eccentricity - eccentricity).abs() < 0.08, "{star:?}");
        assert!((analysis.stars[1].x - weak.x).abs() < 0.2);
        assert!(analysis.median_fwhm_px().is_some());
        assert!(analysis.median_eccentricity().is_some());
    }

    #[test]
    fn rejects_noise_isolated_hot_pixels_saturation_and_malformed_frames() {
        let mut pixels = field(96, 96, &[], true);
        pixels[14 * 96 + 55] = 50_000;
        pixels[39 * 96 + 44] = 24_000;
        for y in 67..72 {
            for x in 64..69 {
                pixels[y * 96 + x] = u16::MAX;
            }
        }
        let analysis = detect_stars(&pixels, 96, 96, 16).unwrap();
        assert_eq!(analysis.stars, []);
        assert_eq!(analysis.median_hfr_px(), None);
        assert!(matches!(
            detect_stars(&pixels[..12], 96, 96, 16),
            Err(ImageError::Dimensions)
        ));
        assert!(matches!(
            detect_stars(&pixels, 96, 96, 0),
            Err(ImageError::Dimensions)
        ));
    }

    #[test]
    fn maps_binned_centroids_and_sizes_back_to_input_pixels() {
        let profile = Gaussian {
            x: 23.4,
            y: 29.2,
            sigma_x: 3.4,
            sigma_y: 3.4,
            peak: 3_000.0,
        };
        let (width, height) = (67, 61);
        let pixels = field(width, height, &[profile], false);
        let binned = bin_2x2(&pixels, width, height, u16::MAX);
        let analysis = analyze(
            Plane {
                pixels: &binned,
                width: width / 2,
                height: height / 2,
                saturation: u16::MAX,
            },
            2.0,
        );
        assert_eq!(analysis.stars.len(), 1, "{:?}", analysis.stars);
        let star = analysis.stars[0];
        assert!((star.x - profile.x).abs() < 0.25, "{star:?}");
        assert!((star.y - profile.y).abs() < 0.25, "{star:?}");
        assert!((star.fwhm_px - 8.0).abs() < 0.7, "{star:?}");
    }

    #[test]
    fn detects_an_adc_frame_shifted_into_a_16_bit_container() {
        let profile = Gaussian {
            x: 25.4,
            y: 23.2,
            sigma_x: 1.8,
            sigma_y: 1.8,
            peak: 1_600.0,
        };
        let pixels = field(52, 49, &[profile], false);
        let shifted = pixels.iter().map(|pixel| pixel << 4).collect::<Vec<_>>();
        let unscaled = detect_stars(&pixels, 52, 49, 12).unwrap();
        let scaled = detect_stars(&shifted, 52, 49, 12).unwrap();
        assert_eq!(unscaled.stars.len(), 1);
        assert_eq!(scaled.stars.len(), 1);
        assert!((unscaled.stars[0].hfr_px - scaled.stars[0].hfr_px).abs() < 0.01);
    }

    #[test]
    fn a_bayer_frame_uses_luminance_samples() {
        let profile = Gaussian {
            x: 28.4,
            y: 31.2,
            sigma_x: 3.2,
            sigma_y: 3.2,
            peak: 2_000.0,
        };
        let (width, height) = (72, 64);
        let mut pixels = field(width, height, &[profile], false);
        for row in (0..height).step_by(2) {
            for col in (0..width).step_by(2) {
                pixels[row * width + col] *= 2;
            }
        }
        let frame = RawFrame {
            pixels: ferrosky_core::frame::Pixels::from_vec(pixels),
            width: width as u32,
            height: height as u32,
            bit_depth: 16,
            sensor_type: SensorType::Rggb,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: std::time::Duration::ZERO,
        };
        let analysis = detect_frame(&frame).unwrap();
        assert_eq!(analysis.stars.len(), 1, "{:?}", analysis.stars);
        assert!((analysis.stars[0].x - profile.x).abs() < 0.25);
        assert!((analysis.stars[0].y - profile.y).abs() < 0.25);
    }

    #[test]
    fn a_large_odd_frame_bins_automatically_and_restores_coordinates() {
        let (width, height) = (4_097, 3_913);
        let mut pixels = vec![1_000; width * height];
        let (left, top) = (2_041, 3_841);
        let profile = Gaussian {
            x: 27.2,
            y: 29.4,
            sigma_x: 3.0,
            sigma_y: 3.0,
            peak: 3_000.0,
        };
        let patch = field(56, 58, &[profile], false);
        for (y, row) in patch.as_chunks::<56>().0.iter().enumerate() {
            let start = (top + y) * width + left;
            pixels[start..start + row.len()].copy_from_slice(row);
        }
        let analysis = detect_stars(&pixels, width as u32, height as u32, 16).unwrap();
        assert_eq!(analysis.stars.len(), 1, "{:?}", analysis.stars);
        let star = analysis.stars[0];
        assert!((star.x - (left as f64 + profile.x)).abs() < 0.5, "{star:?}");
        assert!((star.y - (top as f64 + profile.y)).abs() < 0.5, "{star:?}");
    }
}
