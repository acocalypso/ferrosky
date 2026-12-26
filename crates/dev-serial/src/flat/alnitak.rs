// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/FlatDeviceSDKs/AlnitakSDK/AlnitakCommands.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/FlatDeviceSDKs/AlnitakSDK/AlnitakResponses.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/FlatDeviceSDKs/AlnitakSDK/AlnitakDevice.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFlatDevice/AlnitakFlatDevice.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/FlatDevice/AlnitakCommandTest.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/FlatDevice/AlnitakResponseTest.cs

//! Alnitak generic commands (Rev 44, 2017-06-12): Flip-Flat, Flat-Man, Flip-Mask and the
//! Geoptik panels that speak the same protocol.

use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_equipment::{CalibratorState, CoverState, FlatDeviceCaps, FlatDeviceStatus};

use super::{Panel, PanelInfo};
use crate::link::{PortSettings, SerialLink, invalid_response, transact};

/// Port settings: 500 ms timeouts and RTS cleared 2 s after opening.
pub(crate) const SETTINGS: PortSettings = PortSettings {
    timeout: Duration::from_millis(500),
    rts_delay: Some(Duration::from_secs(2)),
};

/// Highest brightness.
const MAX_BRIGHTNESS: u32 = 255;
/// How long a commanded cover move may report "neither open nor closed" with the motor off.
const MOTION_GRACE: Duration = Duration::from_secs(10);

/// A command of the Alnitak protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "protocol command kept for completeness")
    )]
    Ping,
    Open,
    Close,
    LightOn,
    LightOff,
    SetBrightness(u32),
    GetBrightness,
    State,
    FirmwareVersion,
}

impl Command {
    /// The wire text.
    pub(crate) fn text(self) -> String {
        match self {
            Self::Ping => ">POOO\r".into(),
            Self::Open => ">OOOO\r".into(),
            Self::Close => ">COOO\r".into(),
            Self::LightOn => ">LOOO\r".into(),
            Self::LightOff => ">DOOO\r".into(),
            Self::SetBrightness(value) => format!(">B{value:03}\r"),
            Self::GetBrightness => ">JOOO\r".into(),
            Self::State => ">SOOO\r".into(),
            Self::FirmwareVersion => ">VOOO\r".into(),
        }
    }

    /// The response letter.
    fn letter(self) -> u8 {
        match self {
            Self::Ping => b'P',
            Self::Open => b'O',
            Self::Close => b'C',
            Self::LightOn => b'L',
            Self::LightOff => b'D',
            Self::SetBrightness(_) => b'B',
            Self::GetBrightness => b'J',
            Self::State => b'S',
            Self::FirmwareVersion => b'V',
        }
    }
}

/// Product identified by the two-digit device ID of a response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Product {
    pub(crate) name: &'static str,
    pub(crate) supports_open_close: bool,
}

fn product(id: u32) -> Option<Product> {
    let (name, supports_open_close) = match id {
        10 => ("Flat-Man_XL", false),
        15 => ("Flat-Man_L", false),
        19 => ("Flat-Man", false),
        98 => ("Flip-Mask/Remote Dust Cover", true),
        99 => ("Flip-Flat", true),
        _ => return None,
    };
    Some(Product {
        name,
        supports_open_close,
    })
}

/// Parsed `*S` state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct State {
    pub(crate) motor_running: bool,
    pub(crate) light_on: bool,
    /// `0` neither open nor closed, `1` closed, `2` open, `3` unknown (timed out).
    pub(crate) cover: u8,
}

/// A parsed response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Response {
    pub(crate) product: Product,
    /// Brightness, state or firmware version, depending on the command.
    pub(crate) value: Option<u32>,
    pub(crate) state: Option<State>,
}

fn integer(text: &str) -> Option<i64> {
    text.trim().parse().ok()
}

fn zero_one(byte: u8) -> Option<bool> {
    match byte {
        b'0' => Some(false),
        b'1' => Some(true),
        _ => None,
    }
}

/// Parse the response to `command` (`AlnitakResponse` and its subclasses).
pub(crate) fn parse(command: Command, response: &str) -> Option<Response> {
    let bytes = response.as_bytes();
    if bytes.len() != 7 || !response.is_ascii() || bytes[0] != b'*' {
        return None;
    }
    let id = u32::try_from(integer(&response[2..4])?).ok()?;
    let product = product(id)?;
    let payload = &response[4..7];
    let mut parsed = Response {
        product,
        value: None,
        state: None,
    };
    match command {
        Command::Ping | Command::Open | Command::Close | Command::LightOn | Command::LightOff => {
            (payload == "OOO" && bytes[1] == command.letter()).then_some(parsed)
        }
        Command::SetBrightness(_) | Command::GetBrightness => {
            let brightness = integer(payload)?;
            if !(0..=i64::from(MAX_BRIGHTNESS)).contains(&brightness) {
                return None;
            }
            parsed.value = Some(u32::try_from(brightness).ok()?);
            (bytes[1] == command.letter()).then_some(parsed)
        }
        Command::State => {
            if bytes[1] != b'S' {
                return None;
            }
            let motor_running = zero_one(bytes[4])?;
            let light_on = zero_one(bytes[5])?;
            let cover = match bytes[6] {
                digit @ b'0'..=b'3' => digit - b'0',
                _ => return None,
            };
            parsed.state = Some(State {
                motor_running,
                light_on,
                cover,
            });
            Some(parsed)
        }
        Command::FirmwareVersion => {
            if bytes[1] != b'V' {
                return None;
            }
            parsed.value = Some(u32::try_from(integer(payload)?).ok()?);
            Some(parsed)
        }
    }
}

fn send(link: &mut dyn SerialLink, command: Command) -> DeviceResult<Response> {
    let text = command.text();
    let line = transact(link, &text)?;
    parse(command, &line).ok_or_else(|| invalid_response(&text, &line))
}

/// Alnitak flat panel (`AlnitakFlatDevice`).
#[derive(Default)]
pub(crate) struct Alnitak {
    supports_open_close: bool,
    /// A cover move was commanded at this time and has not finished yet.
    moving_since: Option<Instant>,
}

impl Alnitak {
    fn cover(&mut self, state: State) -> CoverState {
        if state.motor_running {
            return CoverState::Moving;
        }
        let pending = self
            .moving_since
            .is_some_and(|since| since.elapsed() < MOTION_GRACE);
        match state.cover {
            0 if pending => CoverState::Moving,
            1 => {
                self.moving_since = None;
                CoverState::Closed
            }
            2 => {
                self.moving_since = None;
                CoverState::Open
            }
            _ => {
                self.moving_since = None;
                CoverState::Unknown
            }
        }
    }

    fn move_cover(&mut self, link: &mut dyn SerialLink, command: Command) -> DeviceResult<()> {
        if !self.supports_open_close {
            return Err(DeviceError::not_supported("cover motion"));
        }
        send(link, command)?;
        self.moving_since = Some(Instant::now());
        Ok(())
    }
}

impl Panel for Alnitak {
    fn settings(&self) -> PortSettings {
        SETTINGS
    }

    fn connect(&mut self, link: &mut dyn SerialLink, port: &str) -> DeviceResult<PanelInfo> {
        let state = send(link, Command::State)?;
        self.supports_open_close = state.product.supports_open_close;
        let firmware = send(link, Command::FirmwareVersion).map_or_else(
            |_| "no valid firmware version".to_owned(),
            |response| response.value.unwrap_or_default().to_string(),
        );
        Ok(PanelInfo {
            caps: FlatDeviceCaps {
                can_set_cover: self.supports_open_close,
                can_halt_cover: false,
                can_set_light: true,
                max_brightness: Some(MAX_BRIGHTNESS),
            },
            description: format!(
                "{} on port {port}. Firmware version: {firmware}",
                state.product.name
            ),
        })
    }

    fn status(&mut self, link: &mut dyn SerialLink) -> DeviceResult<FlatDeviceStatus> {
        let state = send(link, Command::State)?
            .state
            .ok_or_else(|| DeviceError::invalid("missing state"))?;
        let brightness = send(link, Command::GetBrightness)?.value;
        Ok(FlatDeviceStatus {
            cover: self.supports_open_close.then(|| self.cover(state)),
            calibrator: Some(if state.light_on {
                CalibratorState::Ready
            } else {
                CalibratorState::Off
            }),
            brightness,
        })
    }

    fn open_cover(&mut self, link: &mut dyn SerialLink) -> DeviceResult<()> {
        self.move_cover(link, Command::Open)
    }

    fn close_cover(&mut self, link: &mut dyn SerialLink) -> DeviceResult<()> {
        self.move_cover(link, Command::Close)
    }

    fn set_light(&mut self, link: &mut dyn SerialLink, on: bool) -> DeviceResult<()> {
        send(
            link,
            if on {
                Command::LightOn
            } else {
                Command::LightOff
            },
        )
        .map(drop)
    }

    fn set_brightness(&mut self, link: &mut dyn SerialLink, brightness: u32) -> DeviceResult<()> {
        send(link, Command::SetBrightness(brightness.min(MAX_BRIGHTNESS))).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::fake::ScriptLink;

    #[test]
    fn command_strings() {
        for (command, text) in [
            (Command::Ping, "POOO"),
            (Command::Open, "OOOO"),
            (Command::Close, "COOO"),
            (Command::LightOn, "LOOO"),
            (Command::LightOff, "DOOO"),
            (Command::GetBrightness, "JOOO"),
            (Command::State, "SOOO"),
            (Command::FirmwareVersion, "VOOO"),
        ] {
            assert_eq!(command.text(), format!(">{text}\r"));
        }
        assert_eq!(Command::SetBrightness(100).text(), ">B100\r");
        assert_eq!(Command::SetBrightness(5).text(), ">B005\r");
    }

    #[test]
    fn valid_simple_responses() {
        for (command, response) in [
            (Command::Ping, "*P99OOO"),
            (Command::Open, "*O99OOO"),
            (Command::Close, "*C99OOO"),
            (Command::LightOn, "*L99OOO"),
            (Command::LightOff, "*D99OOO"),
        ] {
            let parsed = parse(command, response).expect(response);
            assert_eq!(parsed.product.name, "Flip-Flat");
            assert!(parsed.product.supports_open_close);
        }
    }

    #[test]
    fn invalid_simple_responses() {
        for (command, response) in [
            (Command::Ping, "*P99000"),
            (Command::Ping, "P99OOO"),
            (Command::Ping, "*P33OOO"),
            (Command::Ping, "*PXXOOO"),
            (Command::Ping, ""),
            (Command::Open, "*O99000"),
            (Command::Open, ""),
            (Command::Close, "*C99000"),
            (Command::Close, ""),
            (Command::LightOn, "*L99000"),
            (Command::LightOn, ""),
            (Command::LightOff, "*D99000"),
            (Command::LightOff, ""),
        ] {
            assert_eq!(parse(command, response), None, "{response}");
        }
    }

    #[test]
    fn brightness_responses() {
        let set = parse(Command::SetBrightness(100), "*B98100").unwrap();
        assert_eq!(set.value, Some(100));
        assert_eq!(set.product.name, "Flip-Mask/Remote Dust Cover");
        assert_eq!(
            parse(Command::GetBrightness, "*J98100").unwrap().value,
            Some(100)
        );
        for response in ["*B33100", "*B99-10", "*B99999", "*B99XXX", ""] {
            assert_eq!(
                parse(Command::SetBrightness(0), response),
                None,
                "{response}"
            );
        }
        for response in ["*J33100", "*J99-10", "*J99999", "*J99XXX", "*B99100", ""] {
            assert_eq!(parse(Command::GetBrightness, response), None, "{response}");
        }
    }

    #[test]
    fn state_responses() {
        for (response, motor, cover, light) in [
            ("*S99000", false, 0, false),
            ("*S99111", true, 1, true),
            ("*S99002", false, 2, false),
            ("*S99003", false, 3, false),
        ] {
            let state = parse(Command::State, response).unwrap().state.unwrap();
            assert_eq!(state.motor_running, motor);
            assert_eq!(state.cover, cover);
            assert_eq!(state.light_on, light);
        }
        for response in ["*S99004", "*S99020", "*S99200", ""] {
            assert_eq!(parse(Command::State, response), None, "{response}");
        }
    }

    #[test]
    fn product_identification() {
        assert!(
            !parse(Command::Ping, "*P10OOO")
                .unwrap()
                .product
                .supports_open_close
        );
        assert_eq!(
            parse(Command::Ping, "*P15OOO").unwrap().product.name,
            "Flat-Man_L"
        );
        assert_eq!(
            parse(Command::Ping, "*P19OOO").unwrap().product.name,
            "Flat-Man"
        );
        assert_eq!(
            parse(Command::FirmwareVersion, "*V99123").unwrap().value,
            Some(123)
        );
    }

    #[test]
    fn transcript_connect_open_and_brightness() {
        let link = ScriptLink::default();
        link.reply(">SOOO\r", "*S99001")
            .reply(">VOOO\r", "*V99003")
            .reply(">SOOO\r", "*S99001")
            .reply(">JOOO\r", "*J99000")
            .reply(">OOOO\r", "*O99OOO")
            .reply(">SOOO\r", "*S99000")
            .reply(">JOOO\r", "*J99000")
            .reply(">SOOO\r", "*S99100")
            .reply(">JOOO\r", "*J99000")
            .reply(">SOOO\r", "*S99002")
            .reply(">JOOO\r", "*J99000")
            .reply(">LOOO\r", "*L99OOO")
            .reply(">B128\r", "*B99128");
        let mut port = link.clone();
        let mut panel = Alnitak::default();
        let info = panel.connect(&mut port, "COM5").unwrap();
        assert!(info.caps.can_set_cover);
        assert_eq!(info.caps.max_brightness, Some(255));
        assert_eq!(
            info.description,
            "Flip-Flat on port COM5. Firmware version: 3"
        );
        let status = panel.status(&mut port).unwrap();
        assert_eq!(status.cover, Some(CoverState::Closed));
        assert_eq!(status.calibrator, Some(CalibratorState::Off));
        panel.open_cover(&mut port).unwrap();
        // Neither open nor closed right after the command counts as moving.
        assert_eq!(
            panel.status(&mut port).unwrap().cover,
            Some(CoverState::Moving)
        );
        assert_eq!(
            panel.status(&mut port).unwrap().cover,
            Some(CoverState::Moving)
        );
        assert_eq!(
            panel.status(&mut port).unwrap().cover,
            Some(CoverState::Open)
        );
        panel.set_light(&mut port, true).unwrap();
        panel.set_brightness(&mut port, 128).unwrap();
        assert!(link.finished());
    }

    #[test]
    fn flat_man_has_no_cover() {
        let link = ScriptLink::default();
        link.reply(">SOOO\r", "*S19000")
            .reply(">VOOO\r", "garbage")
            .reply(">SOOO\r", "*S19010")
            .reply(">JOOO\r", "*J19200");
        let mut port = link.clone();
        let mut panel = Alnitak::default();
        let info = panel.connect(&mut port, "/dev/ttyUSB0").unwrap();
        assert!(!info.caps.can_set_cover);
        assert!(info.description.ends_with("no valid firmware version"));
        let status = panel.status(&mut port).unwrap();
        assert_eq!(status.cover, None);
        assert_eq!(status.calibrator, Some(CalibratorState::Ready));
        assert_eq!(status.brightness, Some(200));
        assert_eq!(
            panel.open_cover(&mut port).unwrap_err().kind,
            ferrosky_core::error::ErrorKind::NotSupported
        );
    }

    #[test]
    fn invalid_state_fails_connect() {
        let link = ScriptLink::default();
        link.reply(">SOOO\r", "*S33000");
        let mut port = link.clone();
        assert!(Alnitak::default().connect(&mut port, "COM1").is_err());
    }
}
