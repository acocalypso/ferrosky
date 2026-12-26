// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! One live stack: reduce (debayer and bin), detect stars, register, calibrate, accumulate.

use crate::accumulate::{Accumulator, Combine};
use crate::calibrate::Calibration;
use crate::register::{RegisterError, RegisterParams, Registration, Similarity, register};
use crate::{MAX_BINNING, StackError};
use ferrosky_core::frame::RawFrame;
use ferrosky_image::debayer::{self, BayerPattern};
use ferrosky_image::downsample::{area_resample, superpixel_resample};
use ferrosky_image::stars::detect_stars;
use std::borrow::Cow;

/// Settings of a stack.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StackerConfig {
    /// Binning factor `1..=4`, applied after the debayer.
    pub binning: u8,
    /// How frames are combined.
    pub combine: Combine,
    /// Reject a frame whose median HFR exceeds this multiple of the reference frame's.
    pub hfr_factor: Option<f64>,
    /// Registration tuning.
    pub register: RegisterParams,
}

impl Default for StackerConfig {
    fn default() -> Self {
        Self {
            binning: 1,
            combine: Combine::Mean,
            hfr_factor: None,
            register: RegisterParams::default(),
        }
    }
}

/// A frame brought to the stack's geometry: debayered where the sensor is a colour mosaic and
/// binned.
#[derive(Debug)]
pub struct Reduced<'a> {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// 1 for mono sensors, 3 for debayered colour.
    pub channels: usize,
    /// Interleaved samples.
    pub data: Cow<'a, [u16]>,
}

fn geometry(
    width: u32,
    height: u32,
    pattern: Option<BayerPattern>,
    binning: u8,
) -> Result<(usize, usize, usize), StackError> {
    let (w, h) = (width as usize, height as usize);
    if !(1..=MAX_BINNING).contains(&binning) || w < 16 || h < 16 {
        return Err(StackError::Dimensions);
    }
    let bin = usize::from(binning);
    let channels = if pattern.is_some() { 3 } else { 1 };
    Ok((w / bin, h / bin, channels))
}

/// Debayer (colour mosaics) and bin a frame. Binning 1 of a mono frame borrows the pixels.
///
/// # Errors
/// [`StackError::Dimensions`] for unusable sizes or binning.
pub fn reduce(frame: &RawFrame, binning: u8) -> Result<Reduced<'_>, StackError> {
    let pattern = BayerPattern::from_sensor(frame.sensor_type, frame.bayer_offset);
    let (ow, oh, channels) = geometry(frame.width, frame.height, pattern, binning)?;
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w * h != frame.pixels.len() {
        return Err(StackError::Dimensions);
    }
    let data = match (pattern, binning) {
        (None, 1) => Cow::Borrowed(&frame.pixels[..]),
        (None, _) => Cow::Owned(area_resample(&frame.pixels, w, h, 1, ow, oh)),
        (Some(p), 1) => Cow::Owned(debayer::bilinear(&frame.pixels, w, h, p)),
        (Some(p), _) => Cow::Owned(superpixel_resample(&frame.pixels, w, h, p, ow, oh)),
    };
    Ok(Reduced {
        width: ow,
        height: oh,
        channels,
        data,
    })
}

/// Bytes a stack of this geometry needs while it runs, including the buffers of one frame in
/// flight (the decoded frame, its reduced copy and the star detector). `with_masters` adds a
/// dark and a flat.
///
/// # Errors
/// [`StackError::Dimensions`] for unusable sizes or binning.
pub fn estimate_bytes(
    config: &StackerConfig,
    width: u32,
    height: u32,
    colour_mosaic: bool,
    with_masters: bool,
) -> Result<usize, StackError> {
    let pattern = colour_mosaic.then_some(BayerPattern::Rggb);
    let (ow, oh, channels) = geometry(width, height, pattern, config.binning)?;
    let samples = ow * oh * channels;
    let pixels = ow * oh;
    let mut bytes = Accumulator::bytes_for(ow, oh, channels, config.combine);
    bytes += 4 * samples; // calibrated f32 frame
    bytes += 2 * samples; // reduced frame
    bytes += 2 * pixels; // luminance for the detector (and its working copy)
    bytes += 2 * pixels;
    bytes += 2 * width as usize * height as usize; // decoded frame
    if with_masters {
        bytes += Calibration::bytes_for(samples);
    }
    Ok(bytes)
}

/// How a frame was registered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameInfo {
    /// Stars measured in the frame.
    pub stars: usize,
    /// Stars that matched the reference (the star count for the reference itself).
    pub inliers: usize,
    /// Registration residual in pixels of the stack.
    pub rms_px: f64,
    /// Translation in pixels of the stack.
    pub shift_px: f64,
    /// Rotation in degrees.
    pub rotation_deg: f64,
    /// Scale relative to the reference.
    pub scale: f64,
    /// Median HFR of the frame in pixels of the stack.
    pub hfr_px: Option<f64>,
}

/// Why a frame was not stacked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rejection {
    /// Fewer stars than the registration needs.
    TooFewStars {
        /// Stars found.
        found: usize,
    },
    /// The star pattern did not match the reference.
    NoMatch,
    /// The stars are softer than the limit.
    Hfr {
        /// Median HFR of the frame.
        hfr_px: f64,
        /// The limit it exceeded.
        limit_px: f64,
    },
    /// The frame has another size or sensor layout than the stack.
    Geometry,
}

impl Rejection {
    /// Stable kebab-case id.
    #[must_use]
    pub fn reason(&self) -> &'static str {
        match self {
            Self::TooFewStars { .. } => "too-few-stars",
            Self::NoMatch => "no-match",
            Self::Hfr { .. } => "hfr",
            Self::Geometry => "geometry",
        }
    }
}

/// What happened to one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrameOutcome {
    /// The frame became the reference.
    Reference(FrameInfo),
    /// The frame was registered and added.
    Accepted(FrameInfo),
    /// The frame was not used.
    Rejected(Rejection),
}

struct ReferenceState {
    stars: Vec<[f64; 2]>,
    hfr_px: Option<f64>,
}

/// A running stack for one target and filter.
pub struct Stacker {
    config: StackerConfig,
    source: (u32, u32),
    pattern: Option<BayerPattern>,
    acc: Accumulator,
    calibration: Calibration,
    reference: Option<ReferenceState>,
    scratch: Vec<f32>,
    luma: Vec<u16>,
    rejected_frames: u32,
}

impl Stacker {
    /// Allocate a stack for frames of the shape of `shape`. Nothing else is allocated until
    /// frames arrive.
    ///
    /// # Errors
    /// [`StackError::Dimensions`] for unusable sizes or binning.
    pub fn new(config: StackerConfig, shape: &RawFrame) -> Result<Self, StackError> {
        let pattern = BayerPattern::from_sensor(shape.sensor_type, shape.bayer_offset);
        let (ow, oh, channels) = geometry(shape.width, shape.height, pattern, config.binning)?;
        Ok(Self {
            config,
            source: (shape.width, shape.height),
            pattern,
            acc: Accumulator::new(ow, oh, channels, config.combine),
            calibration: Calibration::none(),
            reference: None,
            scratch: vec![0.0; ow * oh * channels],
            luma: if channels == 3 {
                vec![0; ow * oh]
            } else {
                Vec::new()
            },
            rejected_frames: 0,
        })
    }

    /// The settings.
    #[must_use]
    pub fn config(&self) -> &StackerConfig {
        &self.config
    }

    /// Width and height of the stack in pixels.
    #[must_use]
    pub fn size(&self) -> (usize, usize) {
        (self.acc.width(), self.acc.height())
    }

    /// Interleaved channels of the stack (1 or 3).
    #[must_use]
    pub fn channels(&self) -> usize {
        self.acc.channels()
    }

    /// Frames stacked, including the reference.
    #[must_use]
    pub fn frames(&self) -> u32 {
        self.acc.frames()
    }

    /// Frames that were not stacked.
    #[must_use]
    pub fn rejected_frames(&self) -> u32 {
        self.rejected_frames
    }

    /// Samples dropped by kappa-sigma rejection.
    #[must_use]
    pub fn rejected_samples(&self) -> u64 {
        self.acc.rejected_samples()
    }

    /// Bytes held by the stack and its masters.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.acc.bytes() + self.calibration.bytes() + 4 * self.scratch.len() + 2 * self.luma.len()
    }

    /// The accumulator, for previews and export.
    #[must_use]
    pub fn accumulator(&self) -> &Accumulator {
        &self.acc
    }

    /// The calibration in use.
    #[must_use]
    pub fn calibration(&self) -> &Calibration {
        &self.calibration
    }

    /// Replace the calibration used for the next frames.
    ///
    /// # Errors
    /// [`StackError::Mismatch`] when the masters do not match the stack geometry.
    pub fn set_calibration(&mut self, calibration: Calibration) -> Result<(), StackError> {
        let samples = self.scratch.len();
        if calibration.samples().is_some_and(|n| n != samples) {
            return Err(StackError::Mismatch);
        }
        self.calibration = calibration;
        Ok(())
    }

    /// Stack one frame.
    pub fn add_frame(&mut self, frame: &RawFrame) -> FrameOutcome {
        let pattern = BayerPattern::from_sensor(frame.sensor_type, frame.bayer_offset);
        if (frame.width, frame.height) != self.source || pattern.is_some() != self.pattern.is_some()
        {
            return self.reject(Rejection::Geometry);
        }
        let Ok(reduced) = reduce(frame, self.config.binning) else {
            return self.reject(Rejection::Geometry);
        };
        let (w, h) = (reduced.width, reduced.height);
        let luma: &[u16] = if reduced.channels == 3 {
            for (out, px) in self.luma.iter_mut().zip(reduced.data.as_chunks::<3>().0) {
                *out = ((u32::from(px[0]) + u32::from(px[1]) + u32::from(px[2])) / 3) as u16;
            }
            &self.luma
        } else {
            &reduced.data
        };
        let Ok(analysis) = detect_stars(luma, w as u32, h as u32, frame.bit_depth) else {
            return self.reject(Rejection::Geometry);
        };
        let stars: Vec<[f64; 2]> = analysis.stars.iter().map(|s| [s.x, s.y]).collect();
        let hfr_px = analysis.median_hfr_px();
        let min_stars = self.config.register.min_stars;

        let decided: Result<(Similarity, FrameInfo, bool), Rejection> = match &self.reference {
            Some(reference) => {
                let too_soft = match (self.config.hfr_factor, reference.hfr_px, hfr_px) {
                    (Some(factor), Some(base), Some(hfr)) if hfr > factor * base => {
                        Some(Rejection::Hfr {
                            hfr_px: hfr,
                            limit_px: factor * base,
                        })
                    }
                    _ => None,
                };
                if let Some(rejection) = too_soft {
                    Err(rejection)
                } else {
                    match register(&reference.stars, &stars, &self.config.register) {
                        Ok(Registration {
                            transform,
                            inliers,
                            rms_px,
                        }) => Ok((
                            transform,
                            FrameInfo {
                                stars: stars.len(),
                                inliers,
                                rms_px,
                                shift_px: transform.shift_px(),
                                rotation_deg: transform.rotation_deg(),
                                scale: transform.scale(),
                                hfr_px,
                            },
                            false,
                        )),
                        Err(RegisterError::TooFewStars { .. }) => {
                            Err(Rejection::TooFewStars { found: stars.len() })
                        }
                        Err(RegisterError::NoMatch) => Err(Rejection::NoMatch),
                    }
                }
            }
            None if stars.len() < min_stars => Err(Rejection::TooFewStars { found: stars.len() }),
            None => Ok((
                Similarity::IDENTITY,
                FrameInfo {
                    stars: stars.len(),
                    inliers: stars.len(),
                    rms_px: 0.0,
                    shift_px: 0.0,
                    rotation_deg: 0.0,
                    scale: 1.0,
                    hfr_px,
                },
                true,
            )),
        };
        let (transform, info, is_reference) = match decided {
            Ok(value) => value,
            Err(rejection) => return self.reject(rejection),
        };

        self.calibration.apply(&reduced.data, &mut self.scratch);
        self.acc.add(&self.scratch, &transform);
        if is_reference {
            self.reference = Some(ReferenceState { stars, hfr_px });
            FrameOutcome::Reference(info)
        } else {
            FrameOutcome::Accepted(info)
        }
    }

    fn reject(&mut self, rejection: Rejection) -> FrameOutcome {
        self.rejected_frames += 1;
        FrameOutcome::Rejected(rejection)
    }
}

impl std::fmt::Debug for Stacker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stacker")
            .field("size", &self.size())
            .field("channels", &self.channels())
            .field("frames", &self.frames())
            .finish_non_exhaustive()
    }
}

/// Synthetic star fields shared by the tests and the benches.
#[doc(hidden)]
pub mod synthetic {
    use ferrosky_core::frame::{Pixels, RawFrame, SensorType};

    /// Deterministic uniform values in `[0, 1)`.
    pub struct Lcg(pub u64);

    #[allow(
        clippy::should_implement_trait,
        reason = "a generator, not an iterator"
    )]
    impl Lcg {
        /// The next value.
        pub fn next(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }

        /// A standard normal value.
        pub fn gauss(&mut self) -> f64 {
            let (u, v) = (self.next().max(1e-12), self.next());
            (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
        }
    }

    /// A star catalogue: `(x, y, peak)` in the field's pixels.
    #[must_use]
    pub fn catalogue(width: u32, height: u32, count: usize, seed: u64) -> Vec<(f64, f64, f64)> {
        let mut rng = Lcg(seed);
        (0..count)
            .map(|_| {
                (
                    20.0 + rng.next() * f64::from(width - 40),
                    20.0 + rng.next() * f64::from(height - 40),
                    1500.0 + rng.next() * 20_000.0,
                )
            })
            .collect()
    }

    /// Render a mono frame of `catalogue` shifted by `(dx, dy)` with Gaussian stars of `sigma`
    /// pixels over a sky of `sky` ADU with Gaussian noise of `noise` ADU.
    #[must_use]
    pub fn render(
        width: u32,
        height: u32,
        catalogue: &[(f64, f64, f64)],
        shift: (f64, f64),
        sigma: f64,
        sky: f64,
        noise: f64,
        seed: u64,
    ) -> RawFrame {
        let (w, h) = (width as usize, height as usize);
        let mut rng = Lcg(seed);
        let mut px: Vec<f32> = (0..w * h)
            .map(|_| (sky + noise * rng.gauss()) as f32)
            .collect();
        let r = (4.0 * sigma).ceil() as isize;
        for &(x, y, peak) in catalogue {
            let (cx, cy) = (x + shift.0, y + shift.1);
            for yy in (cy as isize - r).max(0)..=(cy as isize + r).min(h as isize - 1) {
                for xx in (cx as isize - r).max(0)..=(cx as isize + r).min(w as isize - 1) {
                    let d2 = (xx as f64 - cx).powi(2) + (yy as f64 - cy).powi(2);
                    px[yy as usize * w + xx as usize] +=
                        (peak * (-d2 / (2.0 * sigma * sigma)).exp()) as f32;
                }
            }
        }
        RawFrame {
            width,
            height,
            bit_depth: 16,
            pixels: Pixels::from_vec(
                px.iter()
                    .map(|&v| v.round().clamp(0.0, 65535.0) as u16)
                    .collect(),
            ),
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: std::time::Duration::from_secs(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::synthetic::{catalogue, render};
    use super::*;

    #[test]
    fn dithered_frames_register_and_stack() {
        let (w, h) = (640, 480);
        let stars = catalogue(w, h, 90, 21);
        let mut stacker = Stacker::new(
            StackerConfig::default(),
            &render(w, h, &stars, (0.0, 0.0), 2.0, 1000.0, 15.0, 1),
        )
        .unwrap();
        let mut worst = 0.0f64;
        let first_shift = (-6.0, -7.5); // the shift of frame 0, which becomes the reference
        for i in 0..8u32 {
            let shift = (f64::from(i % 3) * 7.3 - 6.0, f64::from(i % 4) * 5.1 - 7.5);
            let frame = render(w, h, &stars, shift, 2.0, 1000.0, 15.0, 10 + u64::from(i));
            match stacker.add_frame(&frame) {
                FrameOutcome::Reference(info) => assert!(info.stars >= 30, "{info:?}"),
                FrameOutcome::Accepted(info) => {
                    // The frame shows the field shifted by `shift`; registration undoes it.
                    let expected = (shift.0 - first_shift.0).hypot(shift.1 - first_shift.1);
                    worst = worst.max((info.shift_px - expected).abs());
                    assert!(info.rms_px < 0.2, "{info:?}");
                }
                FrameOutcome::Rejected(r) => panic!("frame {i} rejected: {r:?}"),
            }
        }
        assert_eq!(stacker.frames(), 8);
        assert!(worst < 0.1, "shift error {worst}");
    }

    #[test]
    fn starless_and_foreign_frames_are_rejected() {
        let (w, h) = (320, 240);
        let stars = catalogue(w, h, 60, 4);
        let first = render(w, h, &stars, (0.0, 0.0), 2.0, 800.0, 10.0, 1);
        let mut stacker = Stacker::new(StackerConfig::default(), &first).unwrap();
        assert!(matches!(
            stacker.add_frame(&first),
            FrameOutcome::Reference(_)
        ));
        let blank = render(w, h, &[], (0.0, 0.0), 2.0, 800.0, 10.0, 2);
        assert_eq!(
            stacker.add_frame(&blank),
            FrameOutcome::Rejected(Rejection::TooFewStars { found: 0 })
        );
        let other = render(
            w,
            h,
            &catalogue(w, h, 60, 99),
            (0.0, 0.0),
            2.0,
            800.0,
            10.0,
            3,
        );
        assert_eq!(
            stacker.add_frame(&other),
            FrameOutcome::Rejected(Rejection::NoMatch)
        );
        let small = render(160, 120, &stars, (0.0, 0.0), 2.0, 800.0, 10.0, 4);
        assert_eq!(
            stacker.add_frame(&small),
            FrameOutcome::Rejected(Rejection::Geometry)
        );
        assert_eq!(stacker.frames(), 1);
        assert_eq!(stacker.rejected_frames(), 3);
    }

    #[test]
    fn soft_frames_are_rejected_by_hfr() {
        let (w, h) = (320, 240);
        let stars = catalogue(w, h, 60, 4);
        let sharp = render(w, h, &stars, (0.0, 0.0), 1.6, 800.0, 8.0, 1);
        let config = StackerConfig {
            hfr_factor: Some(1.3),
            ..StackerConfig::default()
        };
        let mut stacker = Stacker::new(config, &sharp).unwrap();
        stacker.add_frame(&sharp);
        let soft = render(w, h, &stars, (2.0, 1.0), 3.2, 800.0, 8.0, 2);
        assert!(matches!(
            stacker.add_frame(&soft),
            FrameOutcome::Rejected(Rejection::Hfr { .. })
        ));
    }

    #[test]
    fn binning_halves_the_stack_and_still_registers() {
        let (w, h) = (640, 480);
        let stars = catalogue(w, h, 90, 8);
        let first = render(w, h, &stars, (0.0, 0.0), 2.4, 1000.0, 12.0, 1);
        let config = StackerConfig {
            binning: 2,
            ..StackerConfig::default()
        };
        let mut stacker = Stacker::new(config, &first).unwrap();
        assert_eq!(stacker.size(), (320, 240));
        stacker.add_frame(&first);
        let moved = render(w, h, &stars, (6.0, -4.0), 2.4, 1000.0, 12.0, 2);
        let FrameOutcome::Accepted(info) = stacker.add_frame(&moved) else {
            panic!("not accepted");
        };
        // 6 px and 4 px full resolution are 3 px and 2 px of the binned stack.
        assert!((info.shift_px - 3.0f64.hypot(2.0)).abs() < 0.1, "{info:?}");
        assert!(stacker.bytes() < estimate_bytes(&config, w, h, false, false).unwrap());
    }

    #[test]
    fn estimate_rejects_bad_binning() {
        let config = StackerConfig {
            binning: 5,
            ..StackerConfig::default()
        };
        assert_eq!(
            estimate_bytes(&config, 100, 100, false, false),
            Err(StackError::Dimensions)
        );
    }
}
