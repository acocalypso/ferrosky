// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bias, dark and flat calibration at the stack's resolution.
//!
//! Masters are built from frames that went through the same debayer and binning as the lights
//! ([`reduce`](crate::reduce)), so calibration is one fused pass per light.

use crate::StackError;
use rayon::prelude::*;

/// Smallest accepted normalised flat value; darker pixels are not amplified further.
const FLAT_FLOOR: f32 = 0.05;

/// A master frame: the mean of several calibration frames, in input units.
#[derive(Clone, Debug, PartialEq)]
pub struct MasterFrame {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// Interleaved channels.
    pub channels: usize,
    /// `width * height * channels` samples.
    pub data: Vec<f32>,
    /// Frames averaged.
    pub frames: u32,
}

/// Incremental builder of a [`MasterFrame`].
#[derive(Debug)]
pub struct MasterBuilder {
    master: MasterFrame,
}

impl MasterBuilder {
    /// Start an empty master of the given geometry.
    #[must_use]
    pub fn new(width: usize, height: usize, channels: usize) -> Self {
        Self {
            master: MasterFrame {
                width,
                height,
                channels,
                data: vec![0.0; width * height * channels],
                frames: 0,
            },
        }
    }

    /// Fold one reduced frame into the running mean.
    ///
    /// # Errors
    /// [`StackError::Mismatch`] when the frame has another size.
    pub fn add(&mut self, samples: &[u16]) -> Result<(), StackError> {
        if samples.len() != self.master.data.len() {
            return Err(StackError::Mismatch);
        }
        self.master.frames += 1;
        let n = self.master.frames as f32;
        self.master
            .data
            .par_iter_mut()
            .zip(samples.par_iter())
            .for_each(|(m, &s)| *m += (f32::from(s) - *m) / n);
        Ok(())
    }

    /// The master, or `None` when no frame was added.
    #[must_use]
    pub fn finish(self) -> Option<MasterFrame> {
        (self.master.frames > 0).then_some(self.master)
    }
}

/// Per-sample calibration: `(raw - offset) * gain`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Calibration {
    offset: Option<Vec<f32>>,
    gain: Option<Vec<f32>>,
    bias: bool,
    dark: bool,
    flat: bool,
}

impl Calibration {
    /// No calibration.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// Combine masters. A dark is expected to contain the bias (same exposure, gain, offset and
    /// temperature as the lights); with only a bias it is subtracted alone. A flat has the bias
    /// removed and is normalised to a mean of 1 per channel.
    ///
    /// # Errors
    /// [`StackError::Mismatch`] when the masters differ in geometry.
    pub fn from_masters(
        bias: Option<&MasterFrame>,
        dark: Option<&MasterFrame>,
        flat: Option<&MasterFrame>,
    ) -> Result<Self, StackError> {
        let reference = [bias, dark, flat].into_iter().flatten().next();
        let Some(reference) = reference else {
            return Ok(Self::none());
        };
        for master in [bias, dark, flat].into_iter().flatten() {
            if (master.width, master.height, master.channels)
                != (reference.width, reference.height, reference.channels)
            {
                return Err(StackError::Mismatch);
            }
        }
        let offset = dark.or(bias).map(|m| m.data.clone());
        let gain = flat.map(|flat| {
            let channels = flat.channels;
            let mut data: Vec<f32> = match bias {
                Some(bias) => flat
                    .data
                    .iter()
                    .zip(&bias.data)
                    .map(|(f, b)| f - b)
                    .collect(),
                None => flat.data.clone(),
            };
            for c in 0..channels {
                let (sum, n) = data
                    .iter()
                    .skip(c)
                    .step_by(channels)
                    .fold((0.0f64, 0usize), |(s, n), &v| (s + f64::from(v), n + 1));
                let mean = (sum / n.max(1) as f64) as f32;
                if mean <= 0.0 {
                    continue;
                }
                for v in data.iter_mut().skip(c).step_by(channels) {
                    *v = 1.0 / (*v / mean).max(FLAT_FLOOR);
                }
            }
            data
        });
        Ok(Self {
            offset,
            gain,
            bias: bias.is_some(),
            dark: dark.is_some(),
            flat: flat.is_some(),
        })
    }

    /// True when applying it changes nothing.
    #[must_use]
    pub fn is_none(&self) -> bool {
        self.offset.is_none() && self.gain.is_none()
    }

    /// Which masters went in: `(bias, dark, flat)`.
    #[must_use]
    pub fn parts(&self) -> (bool, bool, bool) {
        (self.bias, self.dark, self.flat)
    }

    /// Bytes held.
    #[must_use]
    pub fn bytes(&self) -> usize {
        4 * (self.offset.as_ref().map_or(0, Vec::len) + self.gain.as_ref().map_or(0, Vec::len))
    }

    /// Bytes a calibration for `samples` samples holds when all three masters are present.
    #[must_use]
    pub fn bytes_for(samples: usize) -> usize {
        8 * samples
    }

    /// Calibrate `src` into `dst` (same length) in one pass.
    ///
    /// # Panics
    /// When the lengths differ from each other or from the masters.
    pub fn apply(&self, src: &[u16], dst: &mut [f32]) {
        assert_eq!(src.len(), dst.len(), "calibration geometry");
        match (&self.offset, &self.gain) {
            (None, None) => dst
                .par_iter_mut()
                .zip(src.par_iter())
                .for_each(|(d, &s)| *d = f32::from(s)),
            (Some(offset), None) => dst
                .par_iter_mut()
                .zip(src.par_iter().zip(offset.par_iter()))
                .for_each(|(d, (&s, &o))| *d = f32::from(s) - o),
            (None, Some(gain)) => dst
                .par_iter_mut()
                .zip(src.par_iter().zip(gain.par_iter()))
                .for_each(|(d, (&s, &g))| *d = f32::from(s) * g),
            (Some(offset), Some(gain)) => dst
                .par_iter_mut()
                .zip(src.par_iter().zip(offset.par_iter().zip(gain.par_iter())))
                .for_each(|(d, (&s, (&o, &g)))| *d = (f32::from(s) - o) * g),
        }
    }

    /// Length in samples the masters cover, if any.
    #[must_use]
    pub fn samples(&self) -> Option<usize> {
        self.offset.as_ref().or(self.gain.as_ref()).map(Vec::len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn master(value: f32, n: usize) -> MasterFrame {
        MasterFrame {
            width: n,
            height: 1,
            channels: 1,
            data: vec![value; n],
            frames: 1,
        }
    }

    #[test]
    fn builder_averages() {
        let mut builder = MasterBuilder::new(2, 1, 1);
        builder.add(&[10, 20]).unwrap();
        builder.add(&[20, 40]).unwrap();
        let master = builder.finish().unwrap();
        assert_eq!(master.data, vec![15.0, 30.0]);
        assert_eq!(master.frames, 2);
        assert!(MasterBuilder::new(2, 1, 1).add(&[1]).is_err());
        assert!(MasterBuilder::new(2, 1, 1).finish().is_none());
    }

    #[test]
    fn dark_subtracts_and_flat_levels_vignetting() {
        let dark = master(100.0, 4);
        let flat = MasterFrame {
            width: 4,
            height: 1,
            channels: 1,
            data: vec![1000.0, 2000.0, 2000.0, 1000.0],
            frames: 1,
        };
        let cal = Calibration::from_masters(None, Some(&dark), Some(&flat)).unwrap();
        // Vignetted light: the edges see half the flux of the centre.
        let light = [600u16, 1100, 1100, 600];
        let mut out = [0.0f32; 4];
        cal.apply(&light, &mut out);
        // (600-100)/(1000/1500) = 750, (1100-100)/(2000/1500) = 750
        assert!(out.iter().all(|v| (v - 750.0).abs() < 1e-3), "{out:?}");
        assert_eq!(cal.parts(), (false, true, true));
    }

    #[test]
    fn bias_only_and_mismatch() {
        let bias = master(50.0, 3);
        let cal = Calibration::from_masters(Some(&bias), None, None).unwrap();
        let mut out = [0.0f32; 3];
        cal.apply(&[60, 70, 80], &mut out);
        assert_eq!(out, [10.0, 20.0, 30.0]);
        assert_eq!(
            Calibration::from_masters(Some(&bias), Some(&master(1.0, 4)), None),
            Err(StackError::Mismatch)
        );
        assert!(Calibration::none().is_none());
    }
}
