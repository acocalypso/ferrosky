// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN3/MGEN3.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN3/IMG3SDK.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN3/MG3SDK.cs

//! The MGEN-3, driven through Lacerta's `MG3lib` API.

use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

use crate::device::{
    Button, Calibration, CalibrationStatus, CalibrationVectors, DisplayImage, Frame, FunctionState,
    GuideState, Imaging, Led, LedColor, LedState, Mgen, NO_CALIBRATION, Star, no_star,
};

pub(crate) const OK: i32 = 0;
pub(crate) const FAILED_TO_OPEN_DEVICE: i32 = 1;
pub(crate) const CANT_READ_PROTOCOL: i32 = 35;
pub(crate) const CMD_EXEC_ERROR: i32 = 66;
pub(crate) const FUNC_BUSY: i32 = 70;

pub(crate) const DISPLAY_WIDTH: usize = 240;
pub(crate) const DISPLAY_HEIGHT: usize = 320;
/// A calibration vector shorter than this is "no calibration".
const NO_VECTOR: f32 = 1e-7;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DitherParams {
    pub(crate) str_size: u32,
    pub(crate) enable: i32,
    pub(crate) diameter: f32,
    pub(crate) period: i32,
}

/// `mg3calib`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CalibData {
    pub(crate) str_size: u32,
    pub(crate) ra_x: f32,
    pub(crate) ra_y: f32,
    pub(crate) dec_x: f32,
    pub(crate) dec_y: f32,
}

/// `mg3framedata`; packed to 4 bytes like the source's declaration.
#[repr(C, packed(4))]
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameData {
    pub(crate) str_size: u32,
    pub(crate) query: u32,
    pub(crate) star_present: i32,
    pub(crate) ag_enabled: i32,
    pub(crate) frame_idx: u32,
    pub(crate) pos_x: f32,
    pub(crate) pos_y: f32,
    pub(crate) fwhm: f32,
    pub(crate) brightness: f32,
    pub(crate) ag_center_x: f32,
    pub(crate) ag_center_y: f32,
    pub(crate) ag_refpt_x: f32,
    pub(crate) ag_refpt_y: f32,
    pub(crate) cal_ra_x: f32,
    pub(crate) cal_ra_y: f32,
    pub(crate) cal_dec_x: f32,
    pub(crate) cal_dec_y: f32,
    /// Image buffer; never requested.
    pub(crate) image: usize,
    pub(crate) size: [u8; 2],
}

impl FrameData {
    /// An empty record asking for `query` (`LFD_*` flags, without the image).
    pub(crate) fn request(query: u32) -> Self {
        Self {
            str_size: u32::try_from(size_of::<Self>()).unwrap_or(0),
            query,
            star_present: 0,
            ag_enabled: 0,
            frame_idx: u32::MAX,
            pos_x: 0.0,
            pos_y: 0.0,
            fwhm: 0.0,
            brightness: 0.0,
            ag_center_x: 0.0,
            ag_center_y: 0.0,
            ag_refpt_x: 0.0,
            ag_refpt_y: 0.0,
            cal_ra_x: 0.0,
            cal_ra_y: 0.0,
            cal_dec_x: 0.0,
            cal_dec_y: 0.0,
            image: 0,
            size: [0, 0],
        }
    }
}

/// The entry points of `MG3lib` the driver uses. Return values are the library's codes.
pub(crate) trait Mg3Api {
    fn poll_device(&mut self) -> i32;
    fn open(&mut self) -> i32;
    fn close(&mut self);
    fn pulse_esc(&mut self, ms: i32) -> i32;
    fn update_display(&mut self, frame: &mut [u16], leds: &mut [u8; 12], full: bool) -> i32;
    fn button(&mut self, code: i32, up: bool) -> i32;
    fn dither(&mut self) -> i32;
    fn dither_state(&mut self, state: &mut i32) -> i32;
    fn read_dither_params(&mut self, params: &mut DitherParams) -> i32;
    fn read_imaging(&mut self, gain: &mut i32, exposure_ms: &mut i32) -> i32;
    fn set_imaging(&mut self, gain: i32, exposure_ms: i32) -> i32;
    fn read_calibration(&mut self, data: &mut CalibData) -> i32;
    fn set_calibration(&mut self, data: &mut CalibData) -> i32;
    fn start_star_search(&mut self) -> i32;
    fn start_calibration(&mut self) -> i32;
    fn start_guiding(&mut self) -> i32;
    fn stop_guiding(&mut self) -> i32;
    fn cancel_function(&mut self) -> i32;
    fn function_state(&mut self, result: &mut i32) -> i32;
    fn last_frame(&mut self, data: &mut FrameData) -> i32;
}

/// Turn a library return code into an error.
pub(crate) fn check(code: i32) -> DeviceResult<()> {
    let (kind, message) = match code {
        OK => return Ok(()),
        -1 => (ErrorKind::Internal, "the MG3lib handle is invalid"),
        FAILED_TO_OPEN_DEVICE | 2 => (ErrorKind::Disconnected, "the MGEN-3 cannot be reached"),
        9 => (
            ErrorKind::Disconnected,
            "the MGEN-3 stopped answering (switched off or unplugged?)",
        ),
        13 => (ErrorKind::Disconnected, "the MGEN-3 is switching off"),
        14 => (
            ErrorKind::Disconnected,
            "the MGEN-3 reported a system error",
        ),
        CMD_EXEC_ERROR => (ErrorKind::Conflict, "the MGEN-3 cannot do that right now"),
        FUNC_BUSY => (ErrorKind::Busy, "the MGEN-3 is busy with another function"),
        _ => {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                format!("MG3lib reported error {code}"),
            ));
        }
    };
    Err(DeviceError::new(kind, message))
}

/// The internal result of a finished function (`mg3_iretval.h`).
pub(crate) fn function_result(code: i32) -> DeviceResult<()> {
    let (kind, message) = match code {
        // The source treats a cancelled function as done.
        0 | 1 => return Ok(()),
        51 => (
            ErrorKind::Conflict,
            "not possible while the MGEN-3 is guiding",
        ),
        52 => (ErrorKind::Timeout, "the MGEN-3 function timed out"),
        100 => (ErrorKind::Conflict, "the MGEN-3 camera is not active"),
        110 => return Err(no_star()),
        111 => (
            ErrorKind::Driver,
            "the star moved too little: check the guide cable and the mount's guide speed",
        ),
        120 => (ErrorKind::Conflict, "the MGEN-3 is already guiding"),
        400 => (ErrorKind::Busy, "the MGEN-3 camera is busy"),
        500 => {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "the MGEN-3 needs a calibration before it can guide",
            )
            .with_reason(NO_CALIBRATION));
        }
        _ => {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                format!("the MGEN-3 function failed with error {code}"),
            ));
        }
    };
    Err(DeviceError::new(kind, message))
}

pub(crate) struct Mgen3<A: Mg3Api> {
    api: A,
    sleep: fn(Duration),
    display: Vec<u16>,
    leds: [u8; 12],
    display_read: bool,
    /// Result of the last calibration function run by us, while unread.
    calibrating: bool,
}

impl<A: Mg3Api> Mgen3<A> {
    pub(crate) fn new(api: A, sleep: fn(Duration)) -> Self {
        Self {
            api,
            sleep,
            display: vec![0; DISPLAY_WIDTH * DISPLAY_HEIGHT],
            leds: [0; 12],
            display_read: false,
            calibrating: false,
        }
    }

    fn frame(&mut self, query: u32) -> DeviceResult<FrameData> {
        let mut data = FrameData::request(query);
        check(self.api.last_frame(&mut data))?;
        Ok(data)
    }

    fn refresh_display(&mut self) -> DeviceResult<()> {
        let code = self
            .api
            .update_display(&mut self.display, &mut self.leds, !self.display_read);
        check(code)?;
        self.display_read = true;
        Ok(())
    }
}

fn led(brightness: u8, color: u8) -> Option<Led> {
    (brightness > 0).then_some(Led {
        color: match color {
            1 => LedColor::Purple,
            2 => LedColor::Blue,
            _ => LedColor::Red,
        },
        brightness,
    })
}

impl<A: Mg3Api> Mgen for Mgen3<A> {
    fn open(&mut self) -> DeviceResult<()> {
        // As the source: the library looks for the device once before it opens it.
        let polled = self.api.poll_device();
        tracing::debug!(polled, "MGEN-3 poll");
        let mut code = self.api.open();
        if code == CANT_READ_PROTOCOL {
            // Switched off: press ESC and try once more.
            if self.api.pulse_esc(200) != OK {
                return Err(DeviceError::new(
                    ErrorKind::Driver,
                    "unable to turn on the MGEN-3; press ESC on the hand controller",
                ));
            }
            (self.sleep)(Duration::from_secs(5));
            code = self.api.open();
        }
        if code == FAILED_TO_OPEN_DEVICE {
            return Err(DeviceError::new(
                ErrorKind::NotFound,
                "no MGEN-3 found: check the USB cable and the FTDI D2XX driver",
            ));
        }
        check(code)?;
        self.display_read = false;
        Ok(())
    }

    fn close(&mut self) {
        self.api.close();
    }

    fn imaging(&mut self) -> DeviceResult<Imaging> {
        let (mut gain, mut exposure_ms) = (0, 0);
        check(self.api.read_imaging(&mut gain, &mut exposure_ms))?;
        Ok(Imaging {
            gain,
            exposure_ms,
            threshold: 0,
        })
    }

    fn set_imaging(&mut self, imaging: Imaging) -> DeviceResult<()> {
        check(self.api.set_imaging(imaging.gain, imaging.exposure_ms))
    }

    fn dither_amplitude(&mut self) -> DeviceResult<f64> {
        let mut params = DitherParams {
            str_size: 16,
            ..DitherParams::default()
        };
        check(self.api.read_dither_params(&mut params))?;
        Ok(params.diameter.into())
    }

    fn start_camera(&mut self) -> DeviceResult<()> {
        // The star search turns the camera on.
        Ok(())
    }

    fn stop_camera(&mut self) -> DeviceResult<()> {
        Err(DeviceError::not_supported(
            "switching the MGEN-3 camera off remotely",
        ))
    }

    fn start_star_search(&mut self, _imaging: Imaging) -> DeviceResult<Option<u32>> {
        check(self.api.start_star_search())?;
        Ok(None)
    }

    fn stars_found(&mut self) -> DeviceResult<u32> {
        Ok(u32::from(self.frame(0b0001)?.star_present != 0))
    }

    fn star(&mut self, _index: u8) -> DeviceResult<Option<Star>> {
        Ok(None)
    }

    fn set_guide_star(&mut self, _star: Star) -> DeviceResult<()> {
        Ok(())
    }

    fn function_state(&mut self) -> DeviceResult<FunctionState> {
        let mut result = 0;
        match self.api.function_state(&mut result) {
            FUNC_BUSY => Ok(FunctionState::Running),
            code => {
                check(code)?;
                Ok(FunctionState::Finished(function_result(result)))
            }
        }
    }

    fn cancel_function(&mut self) -> DeviceResult<()> {
        // "Busy" is the normal answer when something was running.
        match self.api.cancel_function() {
            FUNC_BUSY => Ok(()),
            code => check(code),
        }
    }

    fn start_calibration(&mut self) -> DeviceResult<()> {
        // As the source: forget the old vectors first (shorter than 1e-6 means none).
        let mut zero = CalibData {
            str_size: 20,
            ra_x: 1e-11,
            ra_y: 1e-11,
            ..CalibData::default()
        };
        check(self.api.set_calibration(&mut zero))?;
        check(self.api.start_calibration())?;
        self.calibrating = true;
        Ok(())
    }

    fn calibration(&mut self) -> DeviceResult<Calibration> {
        let report = |status, error: String, vectors| Calibration {
            status,
            error,
            vectors,
        };
        if self.calibrating {
            match self.function_state()? {
                FunctionState::Running => {
                    return Ok(report(CalibrationStatus::MeasuringRa, String::new(), None));
                }
                FunctionState::Finished(result) => {
                    self.calibrating = false;
                    if let Err(e) = result {
                        return Ok(report(CalibrationStatus::Error, e.message, None));
                    }
                }
            }
        }
        let mut data = CalibData {
            str_size: 20,
            ..CalibData::default()
        };
        check(self.api.read_calibration(&mut data))?;
        if data.ra_x.abs() > NO_VECTOR || data.ra_y.abs() > NO_VECTOR {
            let vectors = CalibrationVectors {
                ra: (data.ra_x, data.ra_y),
                dec: (data.dec_x, data.dec_y),
            };
            Ok(report(
                CalibrationStatus::Done,
                String::new(),
                Some(vectors),
            ))
        } else {
            Ok(report(CalibrationStatus::NotStarted, String::new(), None))
        }
    }

    fn start_guiding(&mut self) -> DeviceResult<()> {
        check(self.api.start_guiding())
    }

    fn stop_guiding(&mut self) -> DeviceResult<()> {
        check(self.api.stop_guiding())
    }

    fn guide_state(&mut self) -> DeviceResult<GuideState> {
        let d = self.frame(0b1111)?;
        let dx = f64::from({ d.pos_x } - { d.ag_center_x });
        let dy = f64::from({ d.pos_y } - { d.ag_center_y });
        Ok(GuideState {
            guiding: d.ag_enabled > 0,
            frame: (d.frame_idx != u32::MAX).then(|| Frame {
                index: d.frame_idx,
                star_seen: d.star_present != 0,
                drift_ra: dx * f64::from({ d.cal_ra_x }) + dy * f64::from({ d.cal_ra_y }),
                drift_dec: dx * f64::from({ d.cal_dec_x }) + dy * f64::from({ d.cal_dec_y }),
            }),
        })
    }

    fn start_dither(&mut self) -> DeviceResult<()> {
        match self.api.dither() {
            CMD_EXEC_ERROR => Err(DeviceError::new(
                ErrorKind::Conflict,
                "the MGEN-3 cannot dither: enable dithering on it and make sure it is guiding",
            )),
            code => check(code),
        }
    }

    fn dithering(&mut self) -> DeviceResult<bool> {
        let mut state = 0;
        check(self.api.dither_state(&mut state))?;
        Ok(state & 1 != 0)
    }

    fn press(&mut self, button: Button) -> DeviceResult<()> {
        let code = button as i32;
        check(self.api.button(code, false))?;
        (self.sleep)(Duration::from_millis(50));
        check(self.api.button(code, true))
    }

    fn leds(&mut self) -> DeviceResult<LedState> {
        self.refresh_display()?;
        let l = self.leds;
        Ok(LedState {
            top_left: led(l[0], l[1]),
            top_right: led(l[2], l[3]),
            left: led(l[4], 0),
            right: led(l[6], 0),
            up: led(l[8], 0),
            down: led(l[10], 0),
        })
    }

    fn display(&mut self) -> DeviceResult<DisplayImage> {
        self.refresh_display()?;
        Ok(DisplayImage::Rgb565 {
            width: 240,
            height: 320,
            pixels: self.display.clone(),
        })
    }
}
