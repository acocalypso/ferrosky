// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/IMGEN.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/CalibrationStatus.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/CalibrationStatusReport.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/FrameInfo.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/GuideState.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/ImagingParameter.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/LEDState.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGENButton.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/StarData.cs

//! What both MGEN generations can do, and the values they exchange.

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

/// MGEN generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// MGEN-2 (FTDI serial link).
    Mgen2,
    /// MGEN-3 (vendor library).
    Mgen3,
}

impl Model {
    /// Product name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Mgen2 => "Lacerta MGEN-2",
            Self::Mgen3 => "Lacerta MGEN-3",
        }
    }

    /// Horizontal pixel size of the guide camera, µm.
    #[must_use]
    pub fn pixel_size_um(self) -> f64 {
        match self {
            Self::Mgen2 => 4.85,
            Self::Mgen3 => 3.75,
        }
    }

    /// Sensor size of the guide camera, pixels.
    #[must_use]
    pub fn sensor_size(self) -> (u32, u32) {
        match self {
            Self::Mgen2 => (752, 582),
            Self::Mgen3 => (1280, 960),
        }
    }
}

/// A button of the hand controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// ESC.
    Esc = 0,
    /// SET.
    Set = 1,
    /// Left.
    Left = 2,
    /// Right.
    Right = 3,
    /// Up.
    Up = 4,
    /// Down.
    Down = 5,
    /// Long press of ESC.
    LongEsc = 6,
}

/// Colour of a lit button LED.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedColor {
    /// Red.
    Red,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// Purple.
    Purple,
}

/// A lit LED.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Led {
    /// Colour.
    pub color: LedColor,
    /// Brightness, 1 to 9.
    pub brightness: u8,
}

/// The six button LEDs; `None` is dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LedState {
    /// ESC, top left (MGEN-2: exposure focus line).
    pub top_left: Option<Led>,
    /// SET, top right (MGEN-2: exposure shutter line).
    pub top_right: Option<Led>,
    /// Up (Dec- correction).
    pub up: Option<Led>,
    /// Down (Dec+ correction).
    pub down: Option<Led>,
    /// Left (RA- correction).
    pub left: Option<Led>,
    /// Right (RA+ correction).
    pub right: Option<Led>,
}

/// The hand controller's screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayImage {
    /// MGEN-2: one byte per pixel (0 or 1), row by row.
    Mono {
        /// Width.
        width: u32,
        /// Height.
        height: u32,
        /// Pixels.
        pixels: Vec<u8>,
    },
    /// MGEN-3: RGB 5-6-5, row by row.
    Rgb565 {
        /// Width.
        width: u32,
        /// Height.
        height: u32,
        /// Pixels.
        pixels: Vec<u16>,
    },
}

/// Gain, exposure and detection threshold of the guide camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Imaging {
    pub(crate) gain: i32,
    pub(crate) exposure_ms: i32,
    /// MGEN-2 only; 0 on the MGEN-3.
    pub(crate) threshold: i32,
}

/// A star of the last MGEN-2 star search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Star {
    pub(crate) x: u16,
    pub(crate) y: u16,
    /// Bit 15 marks a saturated star.
    pub(crate) brightness: u16,
    pub(crate) pixels: u8,
    pub(crate) peak: u8,
}

/// Progress of a calibration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CalibrationStatus {
    NotStarted,
    MeasuringStartPosition,
    MovingDecEliminatingBacklash,
    MeasuringDec,
    MeasuringRa,
    AlmostDone,
    Done,
    Error,
}

/// Calibration vectors in camera pixels per second (MGEN-3 only).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CalibrationVectors {
    pub(crate) ra: (f32, f32),
    pub(crate) dec: (f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Calibration {
    pub(crate) status: CalibrationStatus,
    /// Why it failed; empty otherwise.
    pub(crate) error: String,
    pub(crate) vectors: Option<CalibrationVectors>,
}

/// The last guide frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub(crate) index: u32,
    pub(crate) star_seen: bool,
    /// Drift in pixels.
    pub(crate) drift_ra: f64,
    pub(crate) drift_dec: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GuideState {
    pub(crate) guiding: bool,
    pub(crate) frame: Option<Frame>,
}

/// A long function of the hand controller (MGEN-3).
#[derive(Debug)]
pub(crate) enum FunctionState {
    Running,
    Finished(DeviceResult<()>),
}

/// Reason id: the MGEN sees no guide star.
pub(crate) const NO_STAR: &str = "mgen-no-star";
/// Reason id: guiding needs a calibration first.
pub(crate) const NO_CALIBRATION: &str = "mgen-calibration-missing";

pub(crate) fn has_reason(error: &DeviceError, id: &str) -> bool {
    error.reason.as_ref().is_some_and(|r| r.id == id)
}

pub(crate) fn no_star() -> DeviceError {
    DeviceError::new(ErrorKind::NotFound, "the MGEN sees no guide star").with_reason(NO_STAR)
}

/// One MGEN. Every call blocks; the guider runs them on a dedicated thread.
pub(crate) trait Mgen {
    fn open(&mut self) -> DeviceResult<()>;
    fn close(&mut self);
    fn imaging(&mut self) -> DeviceResult<Imaging>;
    fn set_imaging(&mut self, imaging: Imaging) -> DeviceResult<()>;
    /// Largest dither distance, pixels.
    fn dither_amplitude(&mut self) -> DeviceResult<f64>;
    fn start_camera(&mut self) -> DeviceResult<()>;
    fn stop_camera(&mut self) -> DeviceResult<()>;
    /// Start a star search: `Some(count)` when it has ended, `None` while it runs.
    fn start_star_search(&mut self, imaging: Imaging) -> DeviceResult<Option<u32>>;
    /// Stars of a search that ran as a function.
    fn stars_found(&mut self) -> DeviceResult<u32>;
    /// Star of the last search; `None` when the device picks its stars itself.
    fn star(&mut self, index: u8) -> DeviceResult<Option<Star>>;
    fn set_guide_star(&mut self, star: Star) -> DeviceResult<()>;
    fn function_state(&mut self) -> DeviceResult<FunctionState>;
    fn cancel_function(&mut self) -> DeviceResult<()>;
    fn start_calibration(&mut self) -> DeviceResult<()>;
    fn calibration(&mut self) -> DeviceResult<Calibration>;
    fn start_guiding(&mut self) -> DeviceResult<()>;
    fn stop_guiding(&mut self) -> DeviceResult<()>;
    fn guide_state(&mut self) -> DeviceResult<GuideState>;
    fn start_dither(&mut self) -> DeviceResult<()>;
    fn dithering(&mut self) -> DeviceResult<bool>;
    fn press(&mut self, button: Button) -> DeviceResult<()>;
    fn leds(&mut self) -> DeviceResult<LedState>;
    fn display(&mut self) -> DeviceResult<DisplayImage>;
}
