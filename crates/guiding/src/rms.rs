// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/RMSError.cs

//! RMS of guide steps. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/RMSError.cs`
//! ([`RmsError`], [`RmsUnit`]) plus the accumulator NINA's guide-step history uses to fill it:
//! the population standard deviation of the raw RA and Dec distances, the total as their
//! quadrature sum and the peaks as the largest absolute distance.

use ferrosky_core::meta::RmsMeta;

use crate::GuideStepRecord;

/// One RMS value in pixels and arcseconds (C# `RMSUnit`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RmsUnit {
    /// Pixels.
    pub pixel: f64,
    /// Arcseconds.
    pub arcseconds: f64,
}

impl RmsUnit {
    /// A value of `pixel` pixels and `arcseconds` arcseconds.
    #[must_use]
    pub const fn new(pixel: f64, arcseconds: f64) -> Self {
        Self { pixel, arcseconds }
    }
}

/// RMS and peak errors of a set of guide steps (C# `RMSError`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RmsError {
    /// RA RMS.
    pub ra: RmsUnit,
    /// Dec RMS.
    pub dec: RmsUnit,
    /// Total RMS.
    pub total: RmsUnit,
    /// RA peak.
    pub peak_ra: RmsUnit,
    /// Dec peak.
    pub peak_dec: RmsUnit,
}

impl Default for RmsError {
    /// All zero at a scale of 1 (C# parameterless constructor).
    fn default() -> Self {
        Self::new(0.0, 0.0, 0.0, 0.0, 0.0, 1.0)
    }
}

impl RmsError {
    /// Values in pixels; `scale` (″/px) gives the arcsecond values.
    #[must_use]
    pub fn new(ra: f64, dec: f64, peak_ra: f64, peak_dec: f64, total: f64, scale: f64) -> Self {
        Self {
            ra: RmsUnit::new(ra, ra * scale),
            dec: RmsUnit::new(dec, dec * scale),
            peak_ra: RmsUnit::new(peak_ra, peak_ra * scale),
            peak_dec: RmsUnit::new(peak_dec, peak_dec * scale),
            total: RmsUnit::new(total, total * scale),
        }
    }

    /// The image metadata form (peaks in pixels, as the PHD2 source reports them).
    #[must_use]
    pub fn to_meta(&self) -> RmsMeta {
        RmsMeta {
            ra_px: self.ra.pixel,
            dec_px: self.dec.pixel,
            total_px: self.total.pixel,
            ra_arcsec: self.ra.arcseconds,
            dec_arcsec: self.dec.arcseconds,
            total_arcsec: self.total.arcseconds,
            peak_ra: self.peak_ra.pixel,
            peak_dec: self.peak_dec.pixel,
        }
    }
}

/// Running sums for [`RmsError`] (NINA `RMS`: population standard deviation per axis).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RmsAccumulator {
    n: u32,
    sum_ra: f64,
    sum_ra2: f64,
    sum_dec: f64,
    sum_dec2: f64,
    peak_ra: f64,
    peak_dec: f64,
}

impl RmsAccumulator {
    /// An empty accumulator.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            n: 0,
            sum_ra: 0.0,
            sum_ra2: 0.0,
            sum_dec: 0.0,
            sum_dec2: 0.0,
            peak_ra: 0.0,
            peak_dec: 0.0,
        }
    }

    /// Adds one step's raw RA and Dec distances (pixels).
    pub fn add(&mut self, ra_px: f64, dec_px: f64) {
        self.n += 1;
        self.sum_ra += ra_px;
        self.sum_ra2 += ra_px * ra_px;
        self.sum_dec += dec_px;
        self.sum_dec2 += dec_px * dec_px;
        self.peak_ra = self.peak_ra.max(ra_px.abs());
        self.peak_dec = self.peak_dec.max(dec_px.abs());
    }

    /// Steps added.
    #[must_use]
    pub fn count(&self) -> u32 {
        self.n
    }

    /// The RMS at `scale` ″/px; `None` without steps.
    #[must_use]
    pub fn rms(&self, scale: f64) -> Option<RmsError> {
        if self.n == 0 {
            return None;
        }
        let n = f64::from(self.n);
        let ra = (self.sum_ra2 / n - (self.sum_ra / n).powi(2))
            .max(0.0)
            .sqrt();
        let dec = (self.sum_dec2 / n - (self.sum_dec / n).powi(2))
            .max(0.0)
            .sqrt();
        Some(RmsError::new(
            ra,
            dec,
            self.peak_ra,
            self.peak_dec,
            ra.hypot(dec),
            scale,
        ))
    }
}

/// RMS of `steps` (their raw distances) at `pixel_scale` ″/px (`None` gives 0 arcsec);
/// `None` without steps.
#[must_use]
pub fn rms_of_steps<'a>(
    steps: impl IntoIterator<Item = &'a GuideStepRecord>,
    pixel_scale: Option<f64>,
) -> Option<RmsMeta> {
    let mut acc = RmsAccumulator::new();
    for s in steps {
        acc.add(s.ra_distance_raw, s.dec_distance_raw);
    }
    acc.rms(pixel_scale.unwrap_or(0.0)).map(|r| r.to_meta())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_error_scales_every_unit() {
        let r = RmsError::new(1.0, 2.0, 3.0, 4.0, 5.0, 2.0);
        assert_eq!(r.ra, RmsUnit::new(1.0, 2.0));
        assert_eq!(r.dec, RmsUnit::new(2.0, 4.0));
        assert_eq!(r.peak_ra, RmsUnit::new(3.0, 6.0));
        assert_eq!(r.peak_dec, RmsUnit::new(4.0, 8.0));
        assert_eq!(r.total, RmsUnit::new(5.0, 10.0));
        let d = RmsError::default();
        assert!(d.total.pixel.abs() < f64::EPSILON && d.total.arcseconds.abs() < f64::EPSILON);
    }

    #[test]
    fn accumulator_is_population_stddev() {
        let mut a = RmsAccumulator::new();
        assert!(a.rms(1.0).is_none());
        for (ra, dec) in [(1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, 1.0)] {
            a.add(ra, dec);
        }
        let r = a.rms(1.5).unwrap();
        assert!((r.ra.pixel - 1.0).abs() < 1e-12);
        assert!((r.dec.pixel - 1.0).abs() < 1e-12);
        assert!((r.total.pixel - 2f64.sqrt()).abs() < 1e-12);
        assert!((r.total.arcseconds - 1.5 * 2f64.sqrt()).abs() < 1e-12);
        assert!((r.peak_ra.pixel - 1.0).abs() < 1e-12);
        let m = r.to_meta();
        assert!((m.peak_dec - 1.0).abs() < 1e-12);
        assert_eq!(a.count(), 4);
    }

    #[test]
    fn a_constant_offset_has_no_rms_but_a_peak() {
        let mut a = RmsAccumulator::new();
        a.add(2.0, 0.0);
        a.add(2.0, 0.0);
        let r = a.rms(1.0).unwrap();
        assert!(r.ra.pixel.abs() < 1e-9);
        assert!((r.peak_ra.pixel - 2.0).abs() < 1e-12);
    }
}
