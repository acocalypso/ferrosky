// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2014 Bruce Waddington
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Imaging/DarkLibrary.cs (PHD2 src/camera.cpp, src/image_math.cpp, src/darks_dialog.cpp a6c02722)

//! Dark frame library: master darks keyed by binning and exposure, PHD2 dark selection and
//! subtraction with pedestal, and the master dark builder.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use super::image_math;
use crate::core::guide_frame::GuideFrame;
use crate::core::int_rect::IntRect;

/// How the light-frame median entering the pedestal formula is determined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DarkPedestalMode {
    /// Behaviour of a running PHD2: `Subtract()` reads `light.MedianADU` before `CalcStats()` has
    /// run for the new frame, so the light median is effectively 0 and the pedestal equals the dark
    /// median. Keeps the background well above 0 (no clipping of noise).
    #[default]
    Phd2Runtime,
    /// The formula as written: `pedestal = max(median(dark ROI) - median(light ROI), 0)` using the
    /// real median of the light frame.
    LightMedian,
}

/// A master dark frame held by the [`DarkLibrary`].
#[derive(Debug, Clone, PartialEq)]
pub struct DarkFrame {
    /// The dark frame.
    pub frame: GuideFrame,
    /// Pre-computed full-frame median ADU (PHD2 `usImage::MedianADU`).
    pub median_adu: u16,
}

impl DarkFrame {
    /// Wraps a frame and computes its full-frame median.
    #[must_use]
    pub fn new(frame: GuideFrame) -> Self {
        let median_adu = image_math::histogram_stats(
            &frame.pixels,
            frame.width,
            IntRect::new(0, 0, frame.width, frame.height),
        )
        .median;
        Self { frame, median_adu }
    }

    /// Exposure of the dark, ms.
    #[must_use]
    pub fn exposure_ms(&self) -> f64 {
        self.frame.exposure_ms
    }

    /// Binning of the dark.
    #[must_use]
    pub fn binning(&self) -> i32 {
        self.frame.binning
    }
}

/// Exposure key ordered like C# `double.CompareTo` (NaN sorts first, `-0.0 == 0.0`).
#[derive(Debug, Clone, Copy)]
struct ExposureKey(f64);

impl PartialEq for ExposureKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for ExposureKey {}

impl PartialOrd for ExposureKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ExposureKey {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.0.is_nan(), other.0.is_nan()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => self.0.partial_cmp(&other.0).unwrap_or(Ordering::Equal),
        }
    }
}

#[derive(Debug, Default)]
struct LibraryState {
    // Deviation from PHD2: PHD2 keys darks by exposure only (the library belongs to one camera
    // binning and is invalidated when binning changes); we key by (binning, exposure) and select
    // within the binning.
    darks: BTreeMap<(i32, ExposureKey), Arc<DarkFrame>>,
    pedestal_mode: DarkPedestalMode,
    name: Option<String>,
}

/// Dark library: master darks keyed by binning and exposure, PHD2 dark selection and subtraction
/// with pedestal. Thread-safe for concurrent [`subtract`](Self::subtract) and library updates.
#[derive(Debug, Default)]
pub struct DarkLibrary {
    state: Mutex<LibraryState>,
}

impl DarkLibrary {
    /// PHD2 default number of frames averaged into one master dark.
    pub const DEFAULT_FRAMES_PER_DARK: i32 = 5;

    /// An empty library.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, LibraryState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// How the light median enters the pedestal formula.
    #[must_use]
    pub fn pedestal_mode(&self) -> DarkPedestalMode {
        self.lock().pedestal_mode
    }

    /// Sets the pedestal mode.
    pub fn set_pedestal_mode(&self, mode: DarkPedestalMode) {
        self.lock().pedestal_mode = mode;
    }

    /// Where the library came from (e.g. its file name), for FITS headers of recorded frames.
    #[must_use]
    pub fn name(&self) -> Option<String> {
        self.lock().name.clone()
    }

    /// Sets the library name.
    pub fn set_name(&self, name: Option<String>) {
        self.lock().name = name;
    }

    /// Number of darks.
    #[must_use]
    pub fn count(&self) -> usize {
        self.lock().darks.len()
    }

    /// The darks ordered by binning, then exposure.
    #[must_use]
    pub fn darks(&self) -> Vec<Arc<DarkFrame>> {
        self.lock().darks.values().cloned().collect()
    }

    /// Adds (or replaces) the dark for its exposure and binning (PHD2 `AddDark`).
    pub fn add(&self, dark: GuideFrame) {
        let key = (dark.binning, ExposureKey(dark.exposure_ms));
        let df = Arc::new(DarkFrame::new(dark));
        self.lock().darks.insert(key, df);
    }

    /// Removes all darks.
    pub fn clear(&self) {
        self.lock().darks.clear();
    }

    /// Selects the dark with the smallest exposure >= `exposure_ms`, else the one with the longest
    /// exposure (PHD2 `GuideCamera::SelectDark`), among darks with the given binning.
    #[must_use]
    pub fn select_dark(&self, exposure_ms: f64, binning: i32) -> Option<Arc<DarkFrame>> {
        let g = self.lock();
        let mut current = None;
        for ((b, e), v) in &g.darks {
            if *b != binning {
                continue;
            }
            current = Some(Arc::clone(v));
            if e.0 >= exposure_ms {
                break;
            }
        }
        current
    }

    /// Selects the matching dark for the light frame and subtracts it. Returns false when no
    /// compatible dark exists.
    pub fn subtract(&self, light: &mut GuideFrame) -> bool {
        let mode = self.pedestal_mode();
        match self.select_dark(light.exposure_ms, light.binning) {
            Some(dark) => Self::subtract_dark(light, &dark, mode),
            None => false,
        }
    }

    /// PHD2 dark subtraction: `pedestal = max(median(dark ROI) - median(light), 0)`,
    /// `out = clamp(light + pedestal - dark, 0, 65535)`. Only the valid region (subframe) is
    /// processed. Sets `light.pedestal` (needed for saturation detection). Returns false when the
    /// frames are incompatible.
    #[allow(
        clippy::cast_sign_loss,
        reason = "ROI coordinates of a validated frame are non-negative"
    )]
    pub fn subtract_dark(light: &mut GuideFrame, dark: &DarkFrame, mode: DarkPedestalMode) -> bool {
        let d = &dark.frame;
        if light.width != d.width || light.height != d.height {
            return false;
        }
        let roi;
        let median_dark;
        if light.subframe.is_empty() {
            roi = IntRect::new(0, 0, light.width, light.height);
            median_dark = dark.median_adu;
        } else {
            roi = light.subframe;
            median_dark = image_math::median_value_in_roi(&d.pixels, d.width, roi);
        }

        // Deviation from PHD2 (only with DarkPedestalMode::LightMedian): uses the actual light
        // median; the default Phd2Runtime mode reproduces PHD2's effective behaviour (light median
        // not yet computed = 0).
        let median_light = if mode == DarkPedestalMode::LightMedian {
            image_math::median_value_in_roi(&light.pixels, light.width, roi)
        } else {
            0
        };

        // PHD2 only assigns the pedestal when the dark is brighter; the light frame starts at 0.
        if median_dark > median_light {
            light.pedestal = median_dark - median_light;
        }

        let pedestal = i32::from(light.pedestal);
        let w = light.width;
        for y in roi.top()..=roi.bottom() {
            let row = y * w;
            for x in roi.left()..=roi.right() {
                let i = (row + x) as usize;
                // negative: hot pixel in dark frame isn't present in light frame
                let v = (i32::from(light.pixels[i]) + pedestal - i32::from(d.pixels[i]))
                    .clamp(0, 65535);
                light.pixels[i] = v as u16;
            }
        }
        true
    }
}

/// Why a [`MasterDarkBuilder`] call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MasterDarkError {
    /// A frame differs in size or binning from the first one (C# `ArgumentException`).
    #[error("dark frame size/binning mismatch")]
    Mismatch,
    /// `build` without frames (C# `InvalidOperationException`).
    #[error("no dark frames added")]
    NoFrames,
}

#[derive(Debug, Clone, Copy)]
struct FirstFrame {
    width: i32,
    height: i32,
    binning: i32,
    exposure_ms: f64,
    bits_per_pixel: i32,
    start_time: crate::core::clock::Time,
}

/// Averages N dark frames into a master dark (PHD2 `DarksDialog::CreateMasterDarkFrame`: integer
/// sum divided by the frame count).
#[derive(Debug, Default)]
pub struct MasterDarkBuilder {
    sum: Vec<u32>,
    first: Option<FirstFrame>,
    frame_count: i32,
}

impl MasterDarkBuilder {
    /// An empty builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of frames added.
    #[must_use]
    pub fn frame_count(&self) -> i32 {
        self.frame_count
    }

    /// Adds one dark frame. All frames must share size and binning.
    pub fn add(&mut self, dark: &GuideFrame) -> Result<(), MasterDarkError> {
        match self.first {
            None => {
                self.first = Some(FirstFrame {
                    width: dark.width,
                    height: dark.height,
                    binning: dark.binning,
                    exposure_ms: dark.exposure_ms,
                    bits_per_pixel: dark.bits_per_pixel,
                    start_time: dark.start_time,
                });
                self.sum = vec![0; dark.pixels.len()];
            }
            Some(f) => {
                if dark.width != f.width || dark.height != f.height || dark.binning != f.binning {
                    return Err(MasterDarkError::Mismatch);
                }
            }
        }
        for (s, p) in self.sum.iter_mut().zip(&dark.pixels) {
            *s = s.wrapping_add(u32::from(*p));
        }
        self.frame_count += 1;
        Ok(())
    }

    /// Builds the averaged master dark (exposure and binning taken from the first frame).
    pub fn build(&self) -> Result<GuideFrame, MasterDarkError> {
        let Some(first) = self.first else {
            return Err(MasterDarkError::NoFrames);
        };
        let mut master = GuideFrame::new(first.width, first.height);
        master.exposure_ms = first.exposure_ms;
        master.binning = first.binning;
        master.bits_per_pixel = first.bits_per_pixel;
        master.start_time = first.start_time;
        #[allow(clippy::cast_sign_loss, reason = "the frame count is positive here")]
        let n = self.frame_count as u32;
        for (m, s) in master.pixels.iter_mut().zip(&self.sum) {
            *m = (*s / n) as u16;
        }
        Ok(master)
    }

    /// Convenience: averages the given frames.
    pub fn average<'a>(
        frames: impl IntoIterator<Item = &'a GuideFrame>,
    ) -> Result<GuideFrame, MasterDarkError> {
        let mut b = Self::new();
        for f in frames {
            b.add(f)?;
        }
        b.build()
    }
}
