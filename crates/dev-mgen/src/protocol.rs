// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/MGENCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/IMGENCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AppModeCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/GroupedCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/NoOpCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/NoOp2Command.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/FirmwareVersionCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/AutoGuidingCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/CancelCalibrationCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/GetImagingParameterCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/GetStarDataCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/QueryCalibrationCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/QueryCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/SetImagingParameterCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/SetNewGuidingPositionCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/StartCalibrationCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/StartCameraCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/StartGuidingCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/StartStarSearchCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/StopCameraCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/AutoGuidingCommands/StopGuidingCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/DitheringCommands/DitheringCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/DitheringCommands/GetDitherAmplitudeCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/DitheringCommands/GetDitherStateCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/DitheringCommands/StartDitherCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/IOCommands/ButtonCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/IOCommands/GetLEDStatesCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/IOCommands/IOCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/AppMode/IOCommands/ReadDisplayCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/BootMode/PowerOff.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/CompatibilityMode/CompatibilityModeCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/CompatibilityMode/EnterNormalModeCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/MGEN2/Commands/CompatibilityMode/QueryDeviceCommand.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/AnotherCommandInProgressException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/AutoGuidingActiveException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/CalibrationIsMissingException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/CameraIsOffException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/CannotAccessDataException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/CannotDoFunctionsException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/FTDIReadException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/FTDIWriteException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/InvalidScreenException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/NoStarSeenException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/UILockedException.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.MGEN/Exceptions/UnexpectedReturnCodeException.cs

//! The MGEN-2 commands, byte for byte.
//!
//! Unlike the source, a short reply is a timeout: D2XX reports success there and leaves the
//! buffer zeroed, which reads as "OK". Status bytes are read on their own, because an MGEN
//! that refuses a command sends nothing after the status.

use std::io;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, ErrorKind};

use crate::device::{Button, CalibrationStatus, Star, no_star};
use crate::link::MgenLink;

/// Baud rate of the normal mode (both application and boot firmware).
pub(crate) const NORMAL_BAUD: u32 = 250_000;
/// Baud rate of the compatible mode the MGEN starts in.
pub(crate) const COMPATIBLE_BAUD: u32 = 9600;
const TIMEOUT: Duration = Duration::from_secs(1);
/// Wait for a second byte that the firmware may or may not send.
const OPTIONAL_BYTE: Duration = Duration::from_millis(100);

const AUTOGUIDING: u8 = 0xca;
const DITHERING: u8 = 0xa8;
const IO_FUNCTIONS: u8 = 0x5d;

/// Why a command failed.
#[derive(Debug)]
pub(crate) enum CommandError {
    Io(io::Error),
    Timeout,
    UnexpectedReply(u8),
    UiLocked,
    Busy,
    CameraOff,
    AutoGuidingActive,
    NoStar,
    InvalidScreen,
    CannotDoFunctions,
    StarIndex(u8),
    Argument(String),
}

impl From<io::Error> for CommandError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<CommandError> for DeviceError {
    fn from(e: CommandError) -> Self {
        let (kind, message) = match e {
            CommandError::Io(e) => (
                ErrorKind::Disconnected,
                format!("lost the connection to the MGEN: {e}"),
            ),
            CommandError::Timeout => (
                ErrorKind::Timeout,
                "the MGEN did not answer in time; the command may or may not have been carried out"
                    .into(),
            ),
            CommandError::UnexpectedReply(byte) => (
                ErrorKind::Driver,
                format!("the MGEN gave an unexpected answer (0x{byte:02x})"),
            ),
            CommandError::UiLocked => (
                ErrorKind::Busy,
                "the MGEN is busy with its own screen and takes no commands; close the dialog on \
                 the hand controller (ESC) and try again"
                    .into(),
            ),
            CommandError::Busy => (
                ErrorKind::Busy,
                "the MGEN is still carrying out another command".into(),
            ),
            CommandError::CameraOff => (ErrorKind::Conflict, "the MGEN's camera is off".into()),
            CommandError::AutoGuidingActive => (
                ErrorKind::Conflict,
                "not possible while the MGEN is guiding".into(),
            ),
            CommandError::NoStar => return no_star(),
            CommandError::InvalidScreen => (
                ErrorKind::Conflict,
                "the MGEN cannot start guiding from the screen it shows; go back to its main or \
                 guiding screen"
                    .into(),
            ),
            CommandError::CannotDoFunctions => (
                ErrorKind::Busy,
                "the MGEN cannot run this function right now; check its screen".into(),
            ),
            CommandError::StarIndex(index) => (
                ErrorKind::Driver,
                format!("the MGEN has no data for star {index}"),
            ),
            CommandError::Argument(message) => (ErrorKind::InvalidArgument, message),
        };
        DeviceError::new(kind, message)
    }
}

type Result<T> = std::result::Result<T, CommandError>;

/// What identifies a command on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Spec {
    pub(crate) code: u8,
    pub(crate) ack: u8,
    pub(crate) sub: Option<u8>,
    pub(crate) baud: u32,
    pub(crate) timeout: Duration,
}

const fn plain(code: u8, ack: u8) -> Spec {
    Spec {
        code,
        ack,
        sub: None,
        baud: NORMAL_BAUD,
        timeout: TIMEOUT,
    }
}

const fn grouped(code: u8, sub: u8) -> Spec {
    Spec {
        code,
        ack: code,
        sub: Some(sub),
        baud: NORMAL_BAUD,
        timeout: TIMEOUT,
    }
}

/// The link while one command runs: every transfer uses the command's baud rate and timeout.
pub(crate) struct Wire<'a> {
    link: &'a mut dyn MgenLink,
    spec: Spec,
}

impl Wire<'_> {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.link.set_line(self.spec.baud, self.spec.timeout)?;
        self.link.write_all(data)?;
        Ok(())
    }

    fn read_some(&mut self, buffer: &mut [u8]) -> Result<usize> {
        self.link.set_line(self.spec.baud, self.spec.timeout)?;
        Ok(self.link.read(buffer)?)
    }

    fn read<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut buffer = [0; N];
        if self.read_some(&mut buffer)? < N {
            return Err(CommandError::Timeout);
        }
        Ok(buffer)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.read::<1>()?[0])
    }

    /// Read a status byte: `0` is success, the codes named in `refusals` their error.
    fn status(&mut self, refusals: &[u8]) -> Result<()> {
        let status = self.byte()?;
        if status == 0 {
            return Ok(());
        }
        if !refusals.contains(&status) {
            return Err(CommandError::UnexpectedReply(status));
        }
        Err(match status {
            0xf0 => CommandError::UiLocked,
            0xf1 => CommandError::Busy,
            0xf2 => CommandError::CameraOff,
            0xf3 => CommandError::AutoGuidingActive,
            other => CommandError::UnexpectedReply(other),
        })
    }
}

/// One MGEN-2 command.
pub(crate) trait Command {
    type Output;
    fn spec(&self) -> Spec;
    /// The exchange after the command byte, its acknowledgement and the sub-command byte.
    fn body(&self, wire: &mut Wire<'_>) -> Result<Self::Output>;

    /// Run the command on `link`.
    fn execute(&self, link: &mut dyn MgenLink) -> Result<Self::Output> {
        let spec = self.spec();
        let mut wire = Wire { link, spec };
        if let Some(sub) = spec.sub {
            wire.write(&[spec.code])?;
            let ack = wire.byte()?;
            if ack != spec.ack {
                return Err(CommandError::UnexpectedReply(ack));
            }
            wire.write(&[sub])?;
        }
        self.body(&mut wire)
    }
}

/// Probe of the normal mode: `Some(true)` application firmware, `Some(false)` boot firmware,
/// `None` something else.
pub(crate) struct NoOp;

impl Command for NoOp {
    type Output = Option<bool>;
    fn spec(&self) -> Spec {
        plain(0xff, 0xff)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Self::Output> {
        wire.write(&[0xff])?;
        Ok(match wire.byte()? {
            0xff => Some(true),
            0x00 => Some(false),
            _ => None,
        })
    }
}

/// The second probe: `Some(true)` when acknowledged with `0x00`.
pub(crate) struct NoOp2;

impl Command for NoOp2 {
    type Output = Option<bool>;
    fn spec(&self) -> Spec {
        plain(0x00, 0x00)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Self::Output> {
        wire.write(&[0x00])?;
        Ok(match wire.byte()? {
            0x00 => Some(true),
            0xff => Some(false),
            _ => None,
        })
    }
}

/// Firmware version, as `major.minor` in hexadecimal.
pub(crate) struct FirmwareVersion;

impl Command for FirmwareVersion {
    type Output = String;
    fn spec(&self) -> Spec {
        plain(0x03, 0x03)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Self::Output> {
        wire.write(&[0x03])?;
        let ack = wire.byte()?;
        if ack != 0x03 {
            return Err(CommandError::UnexpectedReply(ack));
        }
        let [low, high] = wire.read::<2>()?;
        Ok(format!("{high:x}.{low:x}"))
    }
}

/// Leave the compatible mode; no reply.
pub(crate) struct EnterNormalMode;

impl Command for EnterNormalMode {
    type Output = ();
    fn spec(&self) -> Spec {
        Spec {
            baud: COMPATIBLE_BAUD,
            ..plain(0x42, 0x42)
        }
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Self::Output> {
        wire.write(&[0x42])
    }
}

/// Compatible-mode identification: `Some(true)` boot firmware, `Some(false)` application,
/// `None` for any other answer.
#[cfg_attr(not(test), allow(dead_code))] // Part of the source's command set; not used to connect.
pub(crate) struct QueryDevice;

impl Command for QueryDevice {
    type Output = Option<bool>;
    fn spec(&self) -> Spec {
        Spec {
            baud: COMPATIBLE_BAUD,
            ..plain(0xaa, 0x55)
        }
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Self::Output> {
        wire.write(&[0xaa, 0x01, 0x01])?;
        let mut reply = [0; 5];
        let n = wire.read_some(&mut reply)?;
        if n == 0 {
            return Err(CommandError::Timeout);
        }
        Ok(match &reply[..n] {
            [0x55, 0x03, 0x01, 0x80, 0x01] => Some(true),
            [0x55, 0x03, 0x01, 0x80, 0x02] => Some(false),
            _ => None,
        })
    }
}

/// Power down (boot firmware); no reply.
#[cfg_attr(not(test), allow(dead_code))] // Part of the source's command set; never sent.
pub(crate) struct PowerOff;

impl Command for PowerOff {
    type Output = ();
    fn spec(&self) -> Spec {
        plain(0xe2, 0x00)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Self::Output> {
        wire.write(&[0xe2])
    }
}

pub(crate) struct StartCamera;

impl Command for StartCamera {
    type Output = ();
    fn spec(&self) -> Spec {
        Spec {
            timeout: Duration::from_secs(3),
            ..grouped(AUTOGUIDING, 0xc1)
        }
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<()> {
        wire.status(&[0xf0, 0xf1])
    }
}

pub(crate) struct StopCamera;

impl Command for StopCamera {
    type Output = ();
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0xc0)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<()> {
        wire.status(&[0xf0, 0xf1])
    }
}

pub(crate) struct StartGuiding;

impl Command for StartGuiding {
    type Output = ();
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0x03)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<()> {
        match wire.byte()? {
            0x00 => Ok(()),
            0x01 => Err(CommandError::NoStar),
            0x02 => Err(CommandError::InvalidScreen),
            0xf0 => Err(CommandError::CannotDoFunctions),
            other => Err(CommandError::UnexpectedReply(other)),
        }
    }
}

pub(crate) struct StopGuiding;

impl Command for StopGuiding {
    type Output = ();
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0x01)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<()> {
        match wire.byte()? {
            0x00 => Ok(()),
            0xf0 => Err(CommandError::CannotDoFunctions),
            other => Err(CommandError::UnexpectedReply(other)),
        }
    }
}

/// Parts of the autoguiding query.
pub(crate) const QUERY_STATE: u8 = 2;
pub(crate) const QUERY_FRAME: u8 = 4;

/// The frame record of the autoguiding query, in the device's units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RawFrame {
    /// Lower six bits: frame counter; bit 6: a star was seen.
    pub(crate) index: u8,
    /// Star position, 1/256 pixel.
    pub(crate) x: i32,
    pub(crate) y: i32,
    /// Drift, 1/256 pixel.
    pub(crate) drift_ra: i16,
    pub(crate) drift_dec: i16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct QueryReply {
    /// The MGEN's screen blocks access to the data; the other fields say nothing then.
    pub(crate) locked: bool,
    pub(crate) guiding: bool,
    pub(crate) frame: Option<RawFrame>,
}

/// Autoguiding state and last frame.
pub(crate) struct Query(pub(crate) u8);

fn three_bytes(b: [u8; 3]) -> i32 {
    let sign = if b[2] & 0x80 == 0 { 0 } else { 0xff };
    i32::from_le_bytes([b[0], b[1], b[2], sign])
}

impl Command for Query {
    type Output = QueryReply;
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0x10)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<QueryReply> {
        let mut reply = QueryReply::default();
        match wire.byte()? {
            0x00 => {}
            0xf0 => {
                reply.locked = true;
                return Ok(reply);
            }
            other => return Err(CommandError::UnexpectedReply(other)),
        }
        wire.write(&[self.0])?;
        if self.0 & QUERY_STATE != 0 {
            reply.guiding = wire.byte()? == 0x01;
        }
        if self.0 & QUERY_FRAME != 0 {
            let d = wire.read::<12>()?;
            reply.frame = Some(RawFrame {
                index: d[0],
                x: three_bytes([d[1], d[2], d[3]]),
                y: three_bytes([d[4], d[5], d[6]]),
                drift_ra: i16::from_le_bytes([d[7], d[8]]),
                drift_dec: i16::from_le_bytes([d[9], d[10]]),
            });
        }
        Ok(reply)
    }
}

pub(crate) struct StartCalibration;

impl Command for StartCalibration {
    type Output = ();
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0x20)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<()> {
        wire.status(&[0xf0, 0xf1, 0xf2, 0xf3])
    }
}

pub(crate) struct CancelCalibration;

impl Command for CancelCalibration {
    type Output = ();
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0x2c)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<()> {
        wire.status(&[0xf0, 0xf1])
    }
}

pub(crate) struct QueryCalibration;

impl Command for QueryCalibration {
    type Output = (CalibrationStatus, String);
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0x29)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Self::Output> {
        let status = wire.byte()?;
        if status != 0 {
            return Err(CommandError::UnexpectedReply(status));
        }
        let [state, error] = wire.read::<2>()?;
        let failed = |text: &str| (CalibrationStatus::Error, text.to_owned());
        let plain = |s| (s, String::new());
        Ok(match state {
            0x01 => plain(CalibrationStatus::MeasuringStartPosition),
            0x02 => plain(CalibrationStatus::MovingDecEliminatingBacklash),
            0x03 => plain(CalibrationStatus::MeasuringDec),
            0x04 => plain(CalibrationStatus::MeasuringRa),
            0x05 => plain(CalibrationStatus::AlmostDone),
            0xff => match error {
                0x00 => plain(CalibrationStatus::Done),
                0x01 => failed("The user has canceled the calibration"),
                0x02 => failed("Star has been lost (or wasn't present)"),
                0x04 => failed("Fatal position error detected"),
                0x05 => failed("Orientation error detected"),
                other => failed(&format!("Unknown calibration error {other}")),
            },
            _ => plain(CalibrationStatus::NotStarted),
        })
    }
}

fn check_exposure(gain: u8, exposure_ms: u16) -> Result<()> {
    if !(2..=9).contains(&gain) {
        return Err(CommandError::Argument(format!(
            "the MGEN gain must be 2 to 9, not {gain}"
        )));
    }
    if !(50..=4000).contains(&exposure_ms) {
        return Err(CommandError::Argument(format!(
            "the MGEN exposure time must be 50 to 4000 ms, not {exposure_ms}"
        )));
    }
    Ok(())
}

/// Start a star search; the reply is the number of stars found.
#[derive(Debug)]
pub(crate) struct StartStarSearch {
    gain: u8,
    exposure_ms: u16,
}

impl StartStarSearch {
    pub(crate) fn new(gain: u8, exposure_ms: u16) -> Result<Self> {
        check_exposure(gain, exposure_ms)?;
        Ok(Self { gain, exposure_ms })
    }
}

impl Command for StartStarSearch {
    type Output = u8;
    fn spec(&self) -> Spec {
        Spec {
            // The MGEN answers only when the search has ended.
            timeout: Duration::from_secs(15),
            ..grouped(AUTOGUIDING, 0x30)
        }
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<u8> {
        wire.status(&[0xf0, 0xf1, 0xf2, 0xf3])?;
        let [low, high] = self.exposure_ms.to_le_bytes();
        wire.write(&[self.gain, low, high])?;
        wire.byte()
    }
}

/// Data of one star of the last search.
pub(crate) struct GetStarData(pub(crate) u8);

impl Command for GetStarData {
    type Output = Star;
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0x39)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Star> {
        wire.status(&[0xf0, 0xf1, 0xf2, 0xf3])?;
        wire.write(&[self.0])?;
        let mirror = wire.byte()?;
        if mirror != self.0 {
            return Err(CommandError::StarIndex(self.0));
        }
        let d = wire.read::<8>()?;
        Ok(Star {
            x: u16::from_le_bytes([d[0], d[1]]),
            y: u16::from_le_bytes([d[2], d[3]]),
            brightness: u16::from_le_bytes([d[4], d[5]]),
            pixels: d[6],
            peak: d[7],
        })
    }
}

/// Move the guiding window; `None` sends no coordinates (the source's test double).
pub(crate) struct SetGuidingPosition(pub(crate) Option<(u16, u16)>);

impl Command for SetGuidingPosition {
    type Output = ();
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0x3f)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<()> {
        wire.status(&[0xf0, 0xf1, 0xf2, 0xf3])?;
        if let Some((x, y)) = self.0 {
            let ([a, b], [c, d]) = (x.to_le_bytes(), y.to_le_bytes());
            wire.write(&[a, b, c, d])?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct SetImaging {
    gain: u8,
    exposure_ms: u16,
    threshold: u8,
}

impl SetImaging {
    pub(crate) fn new(gain: u8, exposure_ms: u16, threshold: u8) -> Result<Self> {
        check_exposure(gain, exposure_ms)?;
        if !(1..=99).contains(&threshold) {
            return Err(CommandError::Argument(format!(
                "the MGEN threshold must be 1 to 99, not {threshold}"
            )));
        }
        Ok(Self {
            gain,
            exposure_ms,
            threshold,
        })
    }
}

impl Command for SetImaging {
    type Output = ();
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0x91)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<()> {
        wire.status(&[0xf0, 0xf1, 0xf2])?;
        let [low, high] = self.exposure_ms.to_le_bytes();
        wire.write(&[self.gain, low, high, self.threshold])
    }
}

pub(crate) struct GetImaging;

impl Command for GetImaging {
    /// Gain, exposure in ms, threshold.
    type Output = (u8, u16, u8);
    fn spec(&self) -> Spec {
        grouped(AUTOGUIDING, 0x92)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Self::Output> {
        wire.status(&[0xf0, 0xf1])?;
        let [gain, low, high, threshold] = wire.read::<4>()?;
        Ok((gain, u16::from_le_bytes([low, high]), threshold))
    }
}

/// Bit of the dither state byte: the mount is being moved.
const DITHER_ACTIVE: u8 = 0x10;

/// Whether a dither is running.
pub(crate) struct GetDitherState;

impl Command for GetDitherState {
    type Output = bool;
    fn spec(&self) -> Spec {
        grouped(DITHERING, 0x00)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<bool> {
        Ok(wire.byte()? & DITHER_ACTIVE != 0)
    }
}

pub(crate) struct StartDither;

impl Command for StartDither {
    type Output = ();
    fn spec(&self) -> Spec {
        grouped(DITHERING, 0x01)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<()> {
        wire.status(&[])?;
        // The source reads a state byte after the status; not every firmware sends it.
        wire.spec.timeout = OPTIONAL_BYTE;
        wire.read_some(&mut [0])?;
        Ok(())
    }
}

/// Dither amplitude in pixels; `None` when the firmware sends too little.
pub(crate) struct GetDitherAmplitude;

impl Command for GetDitherAmplitude {
    type Output = Option<f64>;
    fn spec(&self) -> Spec {
        grouped(DITHERING, 0x02)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Option<f64>> {
        let count = usize::from(wire.byte()?);
        if count <= 2 {
            return Ok(None);
        }
        let mut data = vec![0; count];
        if wire.read_some(&mut data)? < count {
            return Err(CommandError::Timeout);
        }
        Ok(Some(f64::from(data[1]) / 100.0 + f64::from(data[2])))
    }
}

/// Press and release a button; no reply.
pub(crate) struct PressButton(pub(crate) Button);

impl Command for PressButton {
    type Output = ();
    fn spec(&self) -> Spec {
        grouped(IO_FUNCTIONS, 0x01)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<()> {
        wire.write(&[self.0 as u8])
    }
}

/// LED bits: 1 blue, 2 green, 4 up, 8 down, 16 left, 32 right.
pub(crate) struct GetLeds;

impl Command for GetLeds {
    type Output = u8;
    fn spec(&self) -> Spec {
        grouped(IO_FUNCTIONS, 0x0a)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<u8> {
        wire.write(&[1])?;
        wire.byte()
    }
}

/// A part of the display buffer.
pub(crate) struct ReadDisplay {
    pub(crate) address: u16,
    pub(crate) length: u8,
}

impl Command for ReadDisplay {
    type Output = Vec<u8>;
    fn spec(&self) -> Spec {
        grouped(IO_FUNCTIONS, 0x0d)
    }
    fn body(&self, wire: &mut Wire<'_>) -> Result<Vec<u8>> {
        let [low, high] = self.address.to_le_bytes();
        wire.write(&[low, high, self.length])?;
        let mut data = vec![0; usize::from(self.length)];
        if wire.read_some(&mut data)? < data.len() {
            return Err(CommandError::Timeout);
        }
        Ok(data)
    }
}
