// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Finds the three diffraction spikes of a Bahtinov mask in a bounded crop.

use crate::run::Region;
use ferrosky_core::frame::RawFrame;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use utoipa::ToSchema;

const ANGLES: usize = 180;
const MAX_REGION: u32 = 512;
const MAX_VOTERS: usize = 8192;

/// One spike in the diffraction pattern.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Spike {
    /// Direction of the line normal in sensor coordinates, from 0 to 180 degrees.
    pub normal_deg: f64,
    /// A point on the fitted line, relative to the full sensor frame.
    pub x_px: f64,
    /// Vertical coordinate of the same point.
    pub y_px: f64,
}

/// Signed image-space focus error and the measured diffraction spikes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MaskResult {
    /// x-coordinate of the intersection of the outer two spikes.
    pub intersection_x_px: f64,
    /// y-coordinate of the intersection of the outer two spikes.
    pub intersection_y_px: f64,
    /// Distance from the middle spike to the intersection along its normal, in pixels.
    pub signed_offset_px: f64,
    /// The two outer spikes with the middle spike at array index 1.
    pub spikes: [Spike; 3],
}

/// Failure to find a usable diffraction pattern.
#[derive(Debug, thiserror::Error)]
pub enum MaskError {
    /// The frame dimensions or requested crop are invalid.
    #[error("use a 24–512 pixel region contained in the sensor frame")]
    Region,
    /// Three distinct diffraction spikes could not be separated.
    #[error("three Bahtinov spikes were not detected in the crop")]
    Pattern,
}

struct Crop<'a> {
    pixels: &'a [u16],
    stride: usize,
    region: Region,
}

impl<'a> Crop<'a> {
    fn new(frame: &'a RawFrame, region: Option<Region>) -> Result<Self, MaskError> {
        let region = region.unwrap_or_else(|| {
            let width_px = frame.width.min(MAX_REGION);
            let height_px = frame.height.min(MAX_REGION);
            Region {
                x_px: (frame.width - width_px) / 2,
                y_px: (frame.height - height_px) / 2,
                width_px,
                height_px,
            }
        });
        if !(24..=MAX_REGION).contains(&region.width_px)
            || !(24..=MAX_REGION).contains(&region.height_px)
            || region
                .x_px
                .checked_add(region.width_px)
                .is_none_or(|right| right > frame.width)
            || region
                .y_px
                .checked_add(region.height_px)
                .is_none_or(|bottom| bottom > frame.height)
            || u64::from(frame.width) * u64::from(frame.height)
                != u64::try_from(frame.pixels.len()).map_err(|_| MaskError::Region)?
        {
            return Err(MaskError::Region);
        }
        let stride = usize::try_from(frame.width).map_err(|_| MaskError::Region)?;
        Ok(Self {
            pixels: &frame.pixels,
            stride,
            region,
        })
    }

    fn rows(&self) -> impl Iterator<Item = &[u16]> {
        let offset = self.region.x_px as usize;
        let length = self.region.width_px as usize;
        self.pixels
            .chunks_exact(self.stride)
            .skip(self.region.y_px as usize)
            .take(self.region.height_px as usize)
            .map(move |row| &row[offset..offset + length])
    }

    fn origin(&self) -> (f64, f64) {
        (
            (f64::from(self.region.width_px) - 1.0) * 0.5,
            (f64::from(self.region.height_px) - 1.0) * 0.5,
        )
    }
}

struct Voter {
    x: f64,
    y: f64,
    brightness: u16,
}

#[derive(Clone, Copy)]
struct Line {
    normal_deg: f64,
    nx: f64,
    ny: f64,
    offset: f64,
    score: f64,
}

/// Calculate focus offset from an image of a single star through a Bahtinov mask.
///
/// The default crop is centred. Smaller crops can isolate a selected star. Call from a blocking
/// worker. The sign follows the fitted middle spike's normal in image coordinates and can be
/// compared across successive images of the same pattern.
///
/// # Errors
/// The crop is invalid or does not show three separable spikes.
pub fn analyze(frame: &RawFrame, region: Option<Region>) -> Result<MaskResult, MaskError> {
    let crop = Crop::new(frame, region)?;
    let (origin_x, origin_y) = crop.origin();
    let voters = voters(&crop, origin_x, origin_y)?;
    let radius =
        usize::try_from(origin_x.hypot(origin_y).ceil() as i32).map_err(|_| MaskError::Region)? + 2;
    let mut bins = vec![0.0; radius * 2 + 1];
    let angles: Vec<Line> = (0..180u16)
        .map(|angle| project(&voters, &mut bins, radius, f64::from(angle)))
        .collect();
    let indexes = triplet(&angles).ok_or(MaskError::Pattern)?;
    let strengths: f64 = voters
        .iter()
        .map(|sample| f64::from(sample.brightness))
        .sum();
    let [a, mid, b] = indexes.map(|index| {
        let line = angles[index];
        let left = angles[(index + ANGLES - 1) % ANGLES].score;
        let right = angles[(index + 1) % ANGLES].score;
        project(
            &voters,
            &mut bins,
            radius,
            (line.normal_deg + peak_delta(left, line.score, right)).rem_euclid(180.0),
        )
    });
    if [a.score, mid.score, b.score]
        .into_iter()
        .any(|score| score < strengths * 0.035)
    {
        return Err(MaskError::Pattern);
    }
    let determinant = a.nx.mul_add(b.ny, -a.ny * b.nx);
    let x = a.offset.mul_add(b.ny, -a.ny * b.offset) / determinant;
    let y = a.nx.mul_add(b.offset, -a.offset * b.nx) / determinant;
    if !x.is_finite() || !y.is_finite() || x.abs() > origin_x || y.abs() > origin_y {
        return Err(MaskError::Pattern);
    }
    let centre_x = f64::from(crop.region.x_px) + origin_x;
    let centre_y = f64::from(crop.region.y_px) + origin_y;
    Ok(MaskResult {
        intersection_x_px: centre_x + x,
        intersection_y_px: centre_y + y,
        signed_offset_px: mid.nx.mul_add(x, mid.ny * y) - mid.offset,
        spikes: [a, mid, b].map(|line| Spike {
            normal_deg: line.normal_deg,
            x_px: line.nx.mul_add(line.offset, centre_x),
            y_px: line.ny.mul_add(line.offset, centre_y),
        }),
    })
}

fn voters(crop: &Crop<'_>, origin_x: f64, origin_y: f64) -> Result<Vec<Voter>, MaskError> {
    let mut background: Vec<u16> = crop
        .rows()
        .step_by(4)
        .flat_map(|row| row.iter().step_by(4).copied())
        .collect();
    let median = percentile(&mut background, 2);
    let mut deviation: Vec<u16> = background
        .iter()
        .map(|value| value.abs_diff(median))
        .collect();
    let threshold = median.saturating_add(percentile(&mut deviation, 2).saturating_mul(6).max(4));
    let high_index = background.len() * 99 / 100;
    let high = *background.select_nth_unstable(high_index).1;
    let cap = high.saturating_sub(threshold).max(64).saturating_mul(4);
    let mut voters = Vec::new();
    for (y, row) in crop.rows().enumerate() {
        let y = f64::from(u16::try_from(y).map_err(|_| MaskError::Region)?) - origin_y;
        for (x, &value) in row
            .iter()
            .enumerate()
            .filter(|(_, value)| **value > threshold)
        {
            let x = f64::from(u16::try_from(x).map_err(|_| MaskError::Region)?) - origin_x;
            voters.push(Voter {
                x,
                y,
                brightness: value.saturating_sub(threshold).min(cap),
            });
        }
    }
    if voters.len() > MAX_VOTERS {
        voters
            .select_nth_unstable_by_key(MAX_VOTERS, |sample| std::cmp::Reverse(sample.brightness));
        voters.truncate(MAX_VOTERS);
    }
    if voters.len() < 24 {
        Err(MaskError::Pattern)
    } else {
        Ok(voters)
    }
}

fn percentile(values: &mut [u16], denominator: usize) -> u16 {
    *values.select_nth_unstable(values.len() / denominator).1
}

fn project(voters: &[Voter], bins: &mut [f64], radius: usize, normal_deg: f64) -> Line {
    let (ny, nx) = (normal_deg * PI / 180.0).sin_cos();
    bins.fill(0.0);
    let centre = f64::from(u16::try_from(radius).unwrap_or(u16::MAX));
    for sample in voters {
        let offset = nx.mul_add(sample.x, ny * sample.y) + centre;
        let Ok(index) = usize::try_from(offset.floor() as i32) else {
            continue;
        };
        if index + 1 >= bins.len() {
            continue;
        }
        let fraction = offset.fract();
        let weight = f64::from(sample.brightness);
        bins[index] += (1.0 - fraction) * weight;
        bins[index + 1] += fraction * weight;
    }
    let mut peak = 1;
    for index in 2..bins.len() - 1 {
        if bins[index] > bins[peak] {
            peak = index;
        }
    }
    let score = bins[peak];
    let peak_position = f64::from(u16::try_from(peak).unwrap_or(u16::MAX));
    let offset = peak_position - centre + peak_delta(bins[peak - 1], score, bins[peak + 1]);
    Line {
        normal_deg,
        nx,
        ny,
        offset,
        score,
    }
}

fn peak_delta(left: f64, center: f64, right: f64) -> f64 {
    let curvature = left + right - 2.0 * center;
    if curvature < -f64::EPSILON {
        (0.5 * (left - right) / curvature).clamp(-0.5, 0.5)
    } else {
        0.0
    }
}

fn triplet(angles: &[Line]) -> Option<[usize; 3]> {
    let peaks: Vec<usize> = (0..ANGLES)
        .filter(|&index| {
            let score = angles[index].score;
            score > angles[(index + ANGLES - 1) % ANGLES].score
                && score >= angles[(index + 1) % ANGLES].score
        })
        .collect();
    let mut best = None;
    let mut best_score = 0.0;
    for &middle in &peaks {
        for &a in &peaks {
            let inner = (middle + ANGLES - a) % ANGLES;
            if !(14..=70).contains(&inner) {
                continue;
            }
            for &b in &peaks {
                let outer = (b + ANGLES - middle) % ANGLES;
                let asymmetry = inner.abs_diff(outer);
                if !(14..=70).contains(&outer) || asymmetry > 8 {
                    continue;
                }
                let symmetry = 1.0 + f64::from(u8::try_from(asymmetry).ok()?) * 0.12;
                let score = (angles[a].score * angles[middle].score * angles[b].score) / symmetry;
                if score > best_score {
                    best = Some([a, middle, b]);
                    best_score = score;
                }
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::frame::{Pixels, SensorType};
    use std::time::Duration;

    fn diffraction(offset: f64) -> RawFrame {
        let mut pixels = Vec::new();
        for y in 0..96 {
            for x in 0..96 {
                let x = f64::from(x) - 49.9;
                let y = f64::from(y) - 43.9;
                let lines = [(25.0_f64, 0.0), (60.0, offset), (95.0, 0.0)];
                let signal = lines
                    .into_iter()
                    .map(|(angle, shift)| {
                        let (ny, nx) = angle.to_radians().sin_cos();
                        let distance = nx.mul_add(x, ny * y) - shift;
                        800.0 * (-0.8 * distance * distance).exp()
                    })
                    .sum::<f64>();
                pixels.push(u16::try_from((100.0 + signal) as i32).unwrap());
            }
        }
        RawFrame {
            width: 96,
            height: 96,
            bit_depth: 16,
            pixels: Pixels::from_vec(pixels),
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::ZERO,
        }
    }

    #[test]
    fn recovers_signed_offsets_on_either_side_of_focus() {
        for offset in [-5.0, 0.0, 5.0] {
            let result = analyze(&diffraction(offset), None).unwrap();
            assert!((result.signed_offset_px + offset).abs() < 0.5, "{result:?}");
            assert!((result.intersection_x_px - 49.9).abs() < 0.5);
            assert!((result.intersection_y_px - 43.9).abs() < 0.5);
        }
    }

    #[test]
    fn rejects_empty_frames_and_outside_regions() {
        let mut frame = diffraction(0.0);
        frame.pixels = Pixels::from_vec(vec![100; 96 * 96]);
        assert!(matches!(analyze(&frame, None), Err(MaskError::Pattern)));
        assert!(matches!(
            analyze(
                &frame,
                Some(Region {
                    x_px: 70,
                    y_px: 0,
                    width_px: 32,
                    height_px: 48
                })
            ),
            Err(MaskError::Region)
        ));
    }
}
