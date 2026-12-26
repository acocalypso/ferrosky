// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/MGEN2.cs

//! The MGEN-2: connect sequence and the operations on top of [`crate::protocol`].

use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

use crate::device::{
    Button, Calibration, DisplayImage, Frame, FunctionState, GuideState, Imaging, Led, LedColor,
    LedState, Mgen, Star,
};
use crate::link::MgenLink;
use crate::protocol::{self as p, Command, CommandError};

/// Attempts for commands that only read; nothing that changes the MGEN is sent twice.
const READ_ATTEMPTS: u32 = 3;
/// Levels of CBUS bit 1 (the ESC line) as output: pressed and released.
const ESC_PRESSED: u8 = 0x22;
const ESC_RELEASED: u8 = 0x20;

/// Opens the link to the MGEN.
pub(crate) type Opener = Box<dyn FnMut() -> DeviceResult<Box<dyn MgenLink>> + Send>;

pub(crate) struct Mgen2 {
    opener: Opener,
    port: String,
    link: Option<Box<dyn MgenLink>>,
    sleep: fn(Duration),
}

impl Mgen2 {
    pub(crate) fn new(port: &str, opener: Opener, sleep: fn(Duration)) -> Self {
        Self {
            opener,
            port: port.to_owned(),
            link: None,
            sleep,
        }
    }

    /// Send `command` once.
    fn send<C: Command>(&mut self, command: &C) -> Result<C::Output, DeviceError> {
        Ok(self.attempt(command)?)
    }

    /// Send a command that changes nothing, again after an unexpected answer.
    fn query<C: Command>(&mut self, command: &C) -> Result<C::Output, DeviceError> {
        let mut attempt = 1;
        loop {
            match self.attempt(command) {
                Err(CommandError::UnexpectedReply(_)) if attempt < READ_ATTEMPTS => {
                    attempt += 1;
                    (self.sleep)(Duration::from_millis(50));
                }
                other => return Ok(other?),
            }
        }
    }

    fn attempt<C: Command>(&mut self, command: &C) -> Result<C::Output, CommandError> {
        let link = self.link.as_deref_mut().ok_or_else(|| {
            CommandError::Io(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "the port is closed",
            ))
        })?;
        // A late reply of an earlier command must not answer this one.
        link.discard_input()?;
        command.execute(link)
    }

    /// Press ESC through the FTDI chip, where the link can.
    fn turn_on(&mut self) -> DeviceResult<()> {
        let Some(link) = self.link.as_deref_mut() else {
            return Ok(());
        };
        let failed = |e: std::io::Error| DeviceError::from(CommandError::Io(e));
        if link.set_cbus(ESC_PRESSED).map_err(failed)? {
            (self.sleep)(Duration::from_millis(100));
            link.set_cbus(ESC_RELEASED).map_err(failed)?;
            (self.sleep)(Duration::from_secs(3));
        }
        Ok(())
    }

    /// Probe, turn on if silent, enter the normal mode and require the application firmware.
    fn handshake(&mut self) -> DeviceResult<()> {
        let io = |e| matches!(e, CommandError::Io(_));
        let first = self.attempt(&p::NoOp);
        let second = self.attempt(&p::NoOp2);
        // The source sees a silent device as `0x00` answers, so it turns it on.
        let silent = matches!(first, Err(CommandError::Timeout) | Ok(None));
        let booting = matches!((&first, &second), (Ok(Some(false)), Ok(Some(true))));
        for result in [first, second] {
            if let Err(e) = result
                && matches!(e, CommandError::Io(_))
            {
                return Err(e.into());
            }
        }
        if silent || booting {
            self.turn_on()?;
        }
        self.send(&p::EnterNormalMode)?;
        (self.sleep)(Duration::from_millis(500));
        let port = &self.port.clone();
        let wrong = || {
            DeviceError::new(
                ErrorKind::NotFound,
                format!("the device on {port} does not answer like an MGEN-2"),
            )
        };
        match self.attempt(&p::NoOp) {
            Ok(Some(true)) => {}
            Ok(Some(false)) => {
                return Err(DeviceError::not_supported(
                    "an MGEN-2 in boot mode (restart its firmware on the hand controller)",
                ));
            }
            Ok(None) => return Err(wrong()),
            Err(CommandError::Timeout) => {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    format!(
                        "no answer from an MGEN-2 on {port}: check the port and switch the MGEN \
                         on (press ESC on the hand controller)"
                    ),
                ));
            }
            Err(e) => {
                let lost = io(e);
                return Err(if lost {
                    DeviceError::new(ErrorKind::Disconnected, format!("lost the port {port}"))
                } else {
                    wrong()
                });
            }
        }
        // Identity: only an MGEN acknowledges the version command like this.
        let version = self.query(&p::FirmwareVersion).map_err(|_| wrong())?;
        tracing::info!(port, firmware = version, "MGEN-2 connected");
        Ok(())
    }

    fn leds_from(bits: u8) -> LedState {
        let led = |mask: u8, color| {
            (bits & mask != 0).then_some(Led {
                color,
                brightness: 9,
            })
        };
        LedState {
            top_left: led(1, LedColor::Blue),
            top_right: led(2, LedColor::Green),
            up: led(4, LedColor::Red),
            down: led(8, LedColor::Red),
            left: led(16, LedColor::Red),
            right: led(32, LedColor::Red),
        }
    }
}

/// The display buffer is eight pages of 128 columns, the lowest bit on top.
pub(crate) fn decode_display(raw: &[u8]) -> Vec<u8> {
    let mut pixels = vec![0; 128 * 64];
    for (index, byte) in raw.iter().take(1024).enumerate() {
        let (page, column) = (index / 128, index % 128);
        for bit in 0..8 {
            pixels[(page * 8 + bit) * 128 + column] = (byte >> bit) & 1;
        }
    }
    pixels
}

fn bounded<T: TryFrom<i32>>(value: i32, what: &str) -> DeviceResult<T> {
    T::try_from(value)
        .map_err(|_| DeviceError::invalid(format!("the MGEN {what} {value} is out of range")))
}

impl Mgen for Mgen2 {
    fn open(&mut self) -> DeviceResult<()> {
        self.link = Some((self.opener)()?);
        let result = self.handshake();
        if result.is_err() {
            self.link = None;
        }
        result
    }

    fn close(&mut self) {
        self.link = None;
    }

    fn imaging(&mut self) -> DeviceResult<Imaging> {
        let (gain, exposure, threshold) = self.query(&p::GetImaging)?;
        Ok(Imaging {
            gain: gain.into(),
            exposure_ms: exposure.into(),
            threshold: threshold.into(),
        })
    }

    fn set_imaging(&mut self, imaging: Imaging) -> DeviceResult<()> {
        let command = p::SetImaging::new(
            bounded(imaging.gain, "gain")?,
            bounded(imaging.exposure_ms, "exposure time")?,
            bounded(imaging.threshold, "threshold")?,
        )?;
        self.send(&command)
    }

    fn dither_amplitude(&mut self) -> DeviceResult<f64> {
        Ok(self.query(&p::GetDitherAmplitude)?.unwrap_or(0.0))
    }

    fn start_camera(&mut self) -> DeviceResult<()> {
        // The source sends it twice: the first one only wakes the camera.
        self.send(&p::StartCamera)?;
        self.send(&p::StartCamera)
    }

    fn stop_camera(&mut self) -> DeviceResult<()> {
        self.send(&p::StopCamera)
    }

    fn start_star_search(&mut self, imaging: Imaging) -> DeviceResult<Option<u32>> {
        let command = p::StartStarSearch::new(
            bounded(imaging.gain, "gain")?,
            bounded(imaging.exposure_ms, "exposure time")?,
        )?;
        Ok(Some(self.send(&command)?.into()))
    }

    fn stars_found(&mut self) -> DeviceResult<u32> {
        Ok(0)
    }

    fn star(&mut self, index: u8) -> DeviceResult<Option<Star>> {
        Ok(Some(self.query(&p::GetStarData(index))?))
    }

    fn set_guide_star(&mut self, star: Star) -> DeviceResult<()> {
        self.send(&p::SetGuidingPosition(Some((star.x, star.y))))
    }

    fn function_state(&mut self) -> DeviceResult<FunctionState> {
        Ok(FunctionState::Finished(Ok(())))
    }

    fn cancel_function(&mut self) -> DeviceResult<()> {
        self.send(&p::CancelCalibration)
    }

    fn start_calibration(&mut self) -> DeviceResult<()> {
        self.send(&p::StartCalibration)
    }

    fn calibration(&mut self) -> DeviceResult<Calibration> {
        let (status, error) = self.query(&p::QueryCalibration)?;
        Ok(Calibration {
            status,
            error,
            vectors: None,
        })
    }

    fn start_guiding(&mut self) -> DeviceResult<()> {
        self.send(&p::StartGuiding)
    }

    fn stop_guiding(&mut self) -> DeviceResult<()> {
        self.send(&p::StopGuiding)
    }

    fn guide_state(&mut self) -> DeviceResult<GuideState> {
        let reply = self.query(&p::Query(p::QUERY_STATE | p::QUERY_FRAME))?;
        // The source reports "not guiding" here, which would look like a stopped guider.
        if reply.locked {
            return Err(CommandError::UiLocked.into());
        }
        Ok(GuideState {
            guiding: reply.guiding,
            frame: reply.frame.map(|f| Frame {
                index: f.index.into(),
                star_seen: f.index & 0x40 != 0,
                drift_ra: f64::from(f.drift_ra) / 256.0,
                drift_dec: f64::from(f.drift_dec) / 256.0,
            }),
        })
    }

    fn start_dither(&mut self) -> DeviceResult<()> {
        self.send(&p::StartDither)
    }

    fn dithering(&mut self) -> DeviceResult<bool> {
        self.query(&p::GetDitherState)
    }

    fn press(&mut self, button: Button) -> DeviceResult<()> {
        self.send(&p::PressButton(button))
    }

    fn leds(&mut self) -> DeviceResult<LedState> {
        Ok(Self::leds_from(self.query(&p::GetLeds)?))
    }

    fn display(&mut self) -> DeviceResult<DisplayImage> {
        const CHUNK: u8 = 128;
        let mut raw = Vec::with_capacity(1024);
        for i in 0..8u16 {
            raw.extend(self.query(&p::ReadDisplay {
                address: i * u16::from(CHUNK),
                length: CHUNK,
            })?);
        }
        Ok(DisplayImage::Mono {
            width: 128,
            height: 64,
            pixels: decode_display(&raw),
        })
    }
}
