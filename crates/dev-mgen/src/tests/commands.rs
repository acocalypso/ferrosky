// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/ButtonCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/CancelCalibrationCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/CommandTestRunner.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/EnterNormalModeCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/FirmwareVersionCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/GetDitherAmplitudeCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/GetDitherStateCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/GetImagingParameterCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/GetLEDStatesCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/GetStarDataCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/NoOpCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/PowerOffCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/QueryCalibrationCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/QueryCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/QueryDeviceTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/ReadDisplayCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/SetImagingParameterCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/SetNewGuidingPositionCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/StartCalibrationCommandtest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/StartCameraCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/StartDitherCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/StartGuidingCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/StartStarSearchCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/StopCameraCommandTest.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/MGEN/Commands/StopGuidingCommandTest.cs

//! The source's command tests: exact bytes written, replies parsed, status codes mapped.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use crate::device::{Button, CalibrationStatus};
use crate::link::MgenLink;
use crate::protocol::{self as p, Command, CommandError, Spec};

/// Records every write and answers reads from a byte stream.
#[derive(Default)]
struct Script {
    replies: VecDeque<u8>,
    writes: Vec<Vec<u8>>,
    bauds: Vec<u32>,
    timeouts: Vec<Duration>,
}

impl Script {
    fn answering(replies: &[&[u8]]) -> Self {
        Self {
            replies: replies.concat().into(),
            ..Self::default()
        }
    }

    fn wrote(&self, expected: &[&[u8]]) {
        assert_eq!(
            self.writes,
            expected.iter().map(|w| w.to_vec()).collect::<Vec<_>>()
        );
    }
}

impl MgenLink for Script {
    fn set_line(&mut self, baud: u32, timeout: Duration) -> io::Result<()> {
        self.bauds.push(baud);
        self.timeouts.push(timeout);
        Ok(())
    }
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.writes.push(data.to_vec());
        Ok(())
    }
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = buffer.len().min(self.replies.len());
        for (slot, byte) in buffer.iter_mut().zip(self.replies.drain(..n)) {
            *slot = byte;
        }
        Ok(n)
    }
    fn discard_input(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[track_caller]
fn assert_spec(spec: Spec, code: u8, ack: u8, sub: Option<u8>, baud: u32, timeout_ms: u64) {
    let expected = Spec {
        code,
        ack,
        sub,
        baud,
        timeout: Duration::from_millis(timeout_ms),
    };
    assert_eq!(spec, expected);
}

#[derive(Debug, PartialEq)]
enum Expect {
    Unexpected,
    Locked,
    Busy,
    CameraOff,
    Guiding,
    NoStar,
    Screen,
    Cannot,
}

fn kind(e: &CommandError) -> Expect {
    match e {
        CommandError::UnexpectedReply(_) => Expect::Unexpected,
        CommandError::UiLocked => Expect::Locked,
        CommandError::Busy => Expect::Busy,
        CommandError::CameraOff => Expect::CameraOff,
        CommandError::AutoGuidingActive => Expect::Guiding,
        CommandError::NoStar => Expect::NoStar,
        CommandError::InvalidScreen => Expect::Screen,
        CommandError::CannotDoFunctions => Expect::Cannot,
        other => panic!("unexpected error {other:?}"),
    }
}

/// The command is acknowledged, then answers `code`.
#[track_caller]
fn refused<C: Command>(command: &C, codes: &[(u8, Expect)])
where
    C::Output: std::fmt::Debug,
{
    let spec = command.spec();
    for (code, expected) in codes {
        let mut script = Script::answering(&[&[spec.ack], &[*code]]);
        let error = command.execute(&mut script).unwrap_err();
        assert_eq!(&kind(&error), expected, "status 0x{code:02x}");
        script.wrote(&[&[spec.code], &[spec.sub.unwrap()]]);
    }
}

use Expect::{Busy, CameraOff, Cannot, Guiding, Locked, NoStar, Screen, Unexpected};

#[test]
fn button() {
    let buttons = [
        Button::Esc,
        Button::Set,
        Button::Left,
        Button::Right,
        Button::Up,
        Button::Down,
        Button::LongEsc,
    ];
    assert_spec(
        p::PressButton(Button::Esc).spec(),
        0x5d,
        0x5d,
        Some(0x01),
        250_000,
        1000,
    );
    for (code, button) in (0u8..).zip(buttons) {
        let mut script = Script::answering(&[&[0x5d]]);
        p::PressButton(button).execute(&mut script).unwrap();
        script.wrote(&[&[0x5d], &[0x01], &[code]]);
    }
}

#[test]
fn cancel_calibration() {
    let c = p::CancelCalibration;
    assert_spec(c.spec(), 0xca, 0xca, Some(0x2c), 250_000, 1000);
    let mut script = Script::answering(&[&[0xca], &[0x00]]);
    c.execute(&mut script).unwrap();
    script.wrote(&[&[0xca], &[0x2c]]);
    refused(
        &c,
        &[
            (0x99, Unexpected),
            (0xf0, Locked),
            (0xf1, Busy),
            (0xf2, Unexpected),
            (0xf3, Unexpected),
        ],
    );
}

#[test]
fn enter_normal_mode() {
    assert_spec(p::EnterNormalMode.spec(), 0x42, 0x42, None, 9600, 1000);
    let mut script = Script::default();
    p::EnterNormalMode.execute(&mut script).unwrap();
    script.wrote(&[&[0x42]]);
    assert_eq!(script.bauds, [9600]);
}

#[test]
fn firmware_version() {
    assert_spec(p::FirmwareVersion.spec(), 0x03, 0x03, None, 250_000, 1000);
    for (low, high, version) in [
        (0x12, 0x02, "2.12"),
        (0xff, 0x01, "1.ff"),
        (0x01, 0xff, "ff.1"),
    ] {
        let mut script = Script::answering(&[&[0x03, low, high]]);
        assert_eq!(p::FirmwareVersion.execute(&mut script).unwrap(), version);
        script.wrote(&[&[0x03]]);
    }
    for code in [0x99, 0xf0, 0xf1, 0xf2, 0xf3] {
        let mut script = Script::answering(&[&[code, 0, 0]]);
        let error = p::FirmwareVersion.execute(&mut script).unwrap_err();
        assert_eq!(kind(&error), Unexpected);
    }
}

#[test]
fn dither_amplitude() {
    let c = p::GetDitherAmplitude;
    assert_spec(c.spec(), 0xa8, 0xa8, Some(0x02), 250_000, 1000);
    let mut script = Script::answering(&[&[0xa8], &[0x03], &[0x10, 0x00, 0x0a]]);
    assert_eq!(c.execute(&mut script).unwrap(), Some(10.0));
    script.wrote(&[&[0xa8], &[0x02]]);
}

#[test]
fn dither_state() {
    let c = p::GetDitherState;
    assert_spec(c.spec(), 0xa8, 0xa8, Some(0x00), 250_000, 1000);
    for (state, active) in [(0b0001_0000, true), (0b0100_0000, false), (0, false)] {
        let mut script = Script::answering(&[&[0xa8], &[state]]);
        assert_eq!(c.execute(&mut script).unwrap(), active);
        script.wrote(&[&[0xa8], &[0x00]]);
    }
}

#[test]
fn get_imaging_parameter() {
    let c = p::GetImaging;
    assert_spec(c.spec(), 0xca, 0xca, Some(0x92), 250_000, 1000);
    let mut script = Script::answering(&[&[0xca], &[0x00, 0x23, 0x33, 0x12, 0x65]]);
    assert_eq!(c.execute(&mut script).unwrap(), (0x23, 0x1233, 0x65));
    script.wrote(&[&[0xca], &[0x92]]);
    refused(&c, &[(0x99, Unexpected), (0xf0, Locked), (0xf1, Busy)]);
}

#[test]
fn led_states() {
    let c = p::GetLeds;
    assert_spec(c.spec(), 0x5d, 0x5d, Some(0x0a), 250_000, 1000);
    for leds in [1 | 8, 4 | 2 | 32, 4] {
        let mut script = Script::answering(&[&[0x5d], &[leds]]);
        assert_eq!(c.execute(&mut script).unwrap(), leds);
        script.wrote(&[&[0x5d], &[0x0a], &[1]]);
    }
}

#[test]
fn star_data() {
    let c = p::GetStarData(1);
    assert_spec(c.spec(), 0xca, 0xca, Some(0x39), 250_000, 1000);
    let mut script = Script::answering(&[
        &[0xca],
        &[0x00],
        &[1],
        &[0x33, 0x12, 0x12, 0x33, 0x01, 0x03, 0x65, 0x78],
    ]);
    let star = c.execute(&mut script).unwrap();
    assert_eq!(
        (star.x, star.y, star.brightness, star.pixels, star.peak),
        (0x1233, 0x3312, 0x0301, 0x65, 0x78)
    );
    script.wrote(&[&[0xca], &[0x39], &[1]]);
    refused(
        &c,
        &[
            (0x99, Unexpected),
            (0xf0, Locked),
            (0xf1, Busy),
            (0xf2, CameraOff),
            (0xf3, Guiding),
        ],
    );
    // The echoed index must be the asked one.
    let mut script = Script::answering(&[&[0xca, 0x00, 0xff]]);
    assert!(matches!(
        c.execute(&mut script),
        Err(CommandError::StarIndex(1))
    ));
}

#[test]
fn no_op() {
    assert_spec(p::NoOp.spec(), 0xff, 0xff, None, 250_000, 1000);
    for (reply, expected) in [(0xff, Some(true)), (0x00, Some(false))] {
        let mut script = Script::answering(&[&[reply]]);
        assert_eq!(p::NoOp.execute(&mut script).unwrap(), expected);
        script.wrote(&[&[0xff]]);
    }
    for reply in [0x99, 0xf0, 0xf1, 0xf2, 0xf3] {
        let mut script = Script::answering(&[&[reply]]);
        assert_eq!(p::NoOp.execute(&mut script).unwrap(), None);
    }
    assert!(matches!(
        p::NoOp.execute(&mut Script::default()),
        Err(CommandError::Timeout)
    ));
}

#[test]
fn power_off() {
    assert_spec(p::PowerOff.spec(), 0xe2, 0x00, None, 250_000, 1000);
    let mut script = Script::default();
    p::PowerOff.execute(&mut script).unwrap();
    script.wrote(&[&[0xe2]]);
}

#[test]
fn query_calibration() {
    use CalibrationStatus as S;
    let c = p::QueryCalibration;
    assert_spec(c.spec(), 0xca, 0xca, Some(0x29), 250_000, 1000);
    for (state, error, status, message) in [
        (0x00, 0x00, S::NotStarted, ""),
        (0x01, 0x00, S::MeasuringStartPosition, ""),
        (0x02, 0x00, S::MovingDecEliminatingBacklash, ""),
        (0x03, 0x00, S::MeasuringDec, ""),
        (0x04, 0x00, S::MeasuringRa, ""),
        (0x05, 0x00, S::AlmostDone, ""),
        (0xff, 0x00, S::Done, ""),
        (
            0xff,
            0x01,
            S::Error,
            "The user has canceled the calibration",
        ),
        (
            0xff,
            0x02,
            S::Error,
            "Star has been lost (or wasn't present)",
        ),
        (0xff, 0x04, S::Error, "Fatal position error detected"),
        (0xff, 0x05, S::Error, "Orientation error detected"),
        (0xff, 0x07, S::Error, "Unknown calibration error 7"),
    ] {
        let mut script = Script::answering(&[&[0xca], &[0x00, state, error]]);
        assert_eq!(
            c.execute(&mut script).unwrap(),
            (status, message.to_owned())
        );
        script.wrote(&[&[0xca], &[0x29]]);
    }
    refused(
        &c,
        &[0x99, 0xf0, 0xf1, 0xf2, 0xf3].map(|code| (code, Unexpected)),
    );
}

#[test]
fn query() {
    let c = p::Query(0);
    assert_spec(c.spec(), 0xca, 0xca, Some(0x10), 250_000, 1000);
    let frame: &[u8] = &[
        0x12, 0x34, 0xff, 0xff, 0x9a, 0xbc, 0xde, 0xf0, 0xff, 0x34, 0x56, 0x78,
    ];
    let decoded = p::RawFrame {
        index: 18,
        x: -204,
        y: -2_179_942,
        drift_ra: -16,
        drift_dec: 22068,
    };
    for (flags, state, with_frame, guiding) in [
        (0, None, false, false),
        (p::QUERY_STATE, Some(0), false, false),
        (p::QUERY_STATE, Some(1), false, true),
        (p::QUERY_FRAME, None, true, false),
        (p::QUERY_FRAME | p::QUERY_STATE, Some(1), true, true),
    ] {
        let mut replies = vec![0xca, 0x00];
        replies.extend(state);
        if with_frame {
            replies.extend_from_slice(frame);
        }
        let mut script = Script::answering(&[&replies]);
        let reply = p::Query(flags).execute(&mut script).unwrap();
        assert_eq!(reply.guiding, guiding);
        assert_eq!(reply.frame, with_frame.then_some(decoded));
        assert!(!reply.locked);
        script.wrote(&[&[0xca], &[0x10], &[flags]]);
    }
    let mut script = Script::answering(&[&[0xca, 0xf0]]);
    assert!(c.execute(&mut script).unwrap().locked);
    refused(&c, &[0x99, 0xf1, 0xf2, 0xf3].map(|code| (code, Unexpected)));
}

#[test]
fn query_device() {
    let c = p::QueryDevice;
    assert_spec(c.spec(), 0xaa, 0x55, None, 9600, 1000);
    for (mode, boot) in [(0x02, false), (0x01, true)] {
        let mut script = Script::answering(&[&[0x55, 0x03, 0x01, 0x80, mode]]);
        assert_eq!(c.execute(&mut script).unwrap(), Some(boot));
        script.wrote(&[&[0xaa, 0x01, 0x01]]);
    }
    for reply in [0x99, 0xf0, 0xf1, 0xf2, 0xf3] {
        let mut script = Script::answering(&[&[reply]]);
        assert_eq!(c.execute(&mut script).unwrap(), None);
    }
}

#[test]
fn read_display() {
    assert_spec(
        p::ReadDisplay {
            address: 0,
            length: 0,
        }
        .spec(),
        0x5d,
        0x5d,
        Some(0x0d),
        250_000,
        1000,
    );
    for (address, length) in [(1u16, 1u8), (1234, 123), (65535, 255)] {
        let chunk: Vec<u8> = (0..length).map(|i| i.wrapping_mul(37)).collect();
        let mut script = Script::answering(&[&[0x5d], &chunk]);
        let data = p::ReadDisplay { address, length }
            .execute(&mut script)
            .unwrap();
        assert_eq!(data, chunk);
        let [low, high] = address.to_le_bytes();
        script.wrote(&[&[0x5d], &[0x0d], &[low, high, length]]);
    }
}

#[test]
fn set_imaging_parameter() {
    let c = p::SetImaging::new(2, 50, 1).unwrap();
    assert_spec(c.spec(), 0xca, 0xca, Some(0x91), 250_000, 1000);
    let mut script = Script::answering(&[&[0xca], &[0x00]]);
    p::SetImaging::new(5, 0x0423, 5)
        .unwrap()
        .execute(&mut script)
        .unwrap();
    script.wrote(&[&[0xca], &[0x91], &[5, 0x23, 0x04, 5]]);
    refused(
        &c,
        &[
            (0x99, Unexpected),
            (0xf0, Locked),
            (0xf1, Busy),
            (0xf2, CameraOff),
            (0xf3, Unexpected),
        ],
    );
    for (gain, exposure, threshold) in [
        (1, 50, 1),
        (10, 50, 1),
        (2, 49, 1),
        (2, 4001, 1),
        (2, 50, 0),
        (2, 50, 100),
    ] {
        assert!(matches!(
            p::SetImaging::new(gain, exposure, threshold),
            Err(CommandError::Argument(_))
        ));
    }
}

#[test]
fn set_new_guiding_position() {
    let c = p::SetGuidingPosition(None);
    assert_spec(c.spec(), 0xca, 0xca, Some(0x3f), 250_000, 1000);
    let mut script = Script::answering(&[&[0xca], &[0x00]]);
    p::SetGuidingPosition(Some((10, 0x0164)))
        .execute(&mut script)
        .unwrap();
    script.wrote(&[&[0xca], &[0x3f], &[10, 0, 0x64, 0x01]]);
    refused(
        &c,
        &[
            (0x99, Unexpected),
            (0xf0, Locked),
            (0xf1, Busy),
            (0xf2, CameraOff),
            (0xf3, Guiding),
        ],
    );
}

#[test]
fn start_calibration() {
    let c = p::StartCalibration;
    assert_spec(c.spec(), 0xca, 0xca, Some(0x20), 250_000, 1000);
    let mut script = Script::answering(&[&[0xca], &[0x00]]);
    c.execute(&mut script).unwrap();
    script.wrote(&[&[0xca], &[0x20]]);
    refused(
        &c,
        &[
            (0x99, Unexpected),
            (0xf0, Locked),
            (0xf1, Busy),
            (0xf2, CameraOff),
            (0xf3, Guiding),
        ],
    );
}

#[test]
fn start_camera() {
    let c = p::StartCamera;
    assert_spec(c.spec(), 0xca, 0xca, Some(0xc1), 250_000, 3000);
    let mut script = Script::answering(&[&[0xca], &[0x00]]);
    c.execute(&mut script).unwrap();
    script.wrote(&[&[0xca], &[0xc1]]);
    refused(
        &c,
        &[
            (0x99, Unexpected),
            (0xf0, Locked),
            (0xf1, Busy),
            (0xf2, Unexpected),
            (0xf3, Unexpected),
        ],
    );
}

#[test]
fn start_dither() {
    let c = p::StartDither;
    assert_spec(c.spec(), 0xa8, 0xa8, Some(0x01), 250_000, 1000);
    for state in [0b0001_0000, 0b0100_0000, 0] {
        let mut script = Script::answering(&[&[0xa8], &[0x00], &[state]]);
        c.execute(&mut script).unwrap();
        script.wrote(&[&[0xa8], &[0x01]]);
        assert!(script.replies.is_empty());
    }
    // Without the second byte the command has succeeded too.
    c.execute(&mut Script::answering(&[&[0xa8, 0x00]])).unwrap();
    refused(&c, &[(0x99, Unexpected)]);
}

#[test]
fn start_guiding() {
    let c = p::StartGuiding;
    assert_spec(c.spec(), 0xca, 0xca, Some(0x03), 250_000, 1000);
    let mut script = Script::answering(&[&[0xca], &[0x00]]);
    c.execute(&mut script).unwrap();
    script.wrote(&[&[0xca], &[0x03]]);
    refused(
        &c,
        &[
            (0x99, Unexpected),
            (0x01, NoStar),
            (0x02, Screen),
            (0xf0, Cannot),
            (0xf1, Unexpected),
            (0xf2, Unexpected),
            (0xf3, Unexpected),
        ],
    );
}

#[test]
fn start_star_search() {
    let c = p::StartStarSearch::new(2, 50).unwrap();
    assert_spec(c.spec(), 0xca, 0xca, Some(0x30), 250_000, 15_000);
    let mut script = Script::answering(&[&[0xca], &[0x00], &[215]]);
    let found = p::StartStarSearch::new(5, 4000)
        .unwrap()
        .execute(&mut script)
        .unwrap();
    assert_eq!(found, 215);
    script.wrote(&[&[0xca], &[0x30], &[5, 0xa0, 0x0f]]);
    refused(
        &c,
        &[
            (0x99, Unexpected),
            (0xf0, Locked),
            (0xf1, Busy),
            (0xf2, CameraOff),
            (0xf3, Guiding),
        ],
    );
    assert!(p::StartStarSearch::new(1, 50).is_err());
    assert!(p::StartStarSearch::new(2, 4001).is_err());
}

#[test]
fn stop_camera() {
    let c = p::StopCamera;
    assert_spec(c.spec(), 0xca, 0xca, Some(0xc0), 250_000, 1000);
    let mut script = Script::answering(&[&[0xca], &[0x00]]);
    c.execute(&mut script).unwrap();
    script.wrote(&[&[0xca], &[0xc0]]);
    refused(
        &c,
        &[
            (0x99, Unexpected),
            (0xf0, Locked),
            (0xf1, Busy),
            (0xf2, Unexpected),
            (0xf3, Unexpected),
        ],
    );
}

#[test]
fn stop_guiding() {
    let c = p::StopGuiding;
    assert_spec(c.spec(), 0xca, 0xca, Some(0x01), 250_000, 1000);
    let mut script = Script::answering(&[&[0xca], &[0x00]]);
    c.execute(&mut script).unwrap();
    script.wrote(&[&[0xca], &[0x01]]);
    refused(
        &c,
        &[
            (0x99, Unexpected),
            (0xf0, Cannot),
            (0xf1, Unexpected),
            (0xf2, Unexpected),
            (0xf3, Unexpected),
        ],
    );
}

#[test]
fn wrong_acknowledgement() {
    let mut script = Script::answering(&[&[0x00]]);
    let error = p::StartGuiding.execute(&mut script).unwrap_err();
    assert_eq!(kind(&error), Unexpected);
    // The sub-command is not sent.
    script.wrote(&[&[0xca]]);
}
