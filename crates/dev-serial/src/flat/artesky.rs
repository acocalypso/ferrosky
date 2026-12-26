// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/FlatDeviceSDKs/Artesky/ArteskyCommands.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/FlatDeviceSDKs/Artesky/ArteskyResponses.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/FlatDeviceSDKs/Artesky/ArteskyDevice.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFlatDevice/ArteskyFlatBox.cs

//! Artesky USB flat box: an Alnitak-like protocol without a cover, `000` acknowledgements
//! and `\r\n` line endings.

use std::time::Duration;

use ferrosky_core::error::{DeviceResult, ErrorKind};
use ferrosky_equipment::{CalibratorState, FlatDeviceCaps, FlatDeviceStatus};

use super::{Panel, PanelInfo};
use crate::link::{PortSettings, SerialLink, invalid_response, transact};

/// Port settings: 1.5 s read timeout.
pub(crate) const SETTINGS: PortSettings = PortSettings {
    timeout: Duration::from_millis(1500),
    rts_delay: None,
};

const MAX_BRIGHTNESS: u32 = 255;

/// A command of the Artesky protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    LightOn,
    LightOff,
    SetBrightness(u32),
    GetBrightness,
    State,
    FirmwareVersion,
}

impl Command {
    pub(crate) fn text(self) -> String {
        match self {
            Self::LightOn => ">LOOO\r".into(),
            Self::LightOff => ">DOOO\r".into(),
            Self::SetBrightness(value) => format!(">B{value:03}\r"),
            Self::GetBrightness => ">JOOO\r".into(),
            Self::State => ">SOOO\r".into(),
            Self::FirmwareVersion => ">VOOO\r".into(),
        }
    }
}

/// Parsed response value: brightness, light state (0/1) or firmware version.
pub(crate) fn parse(command: Command, response: &str) -> Option<u32> {
    let bytes = response.as_bytes();
    if bytes.len() != 7 || !response.is_ascii() || bytes[0] != b'*' {
        return None;
    }
    let payload = &response[4..7];
    let number = || payload.trim().parse::<i64>().ok();
    match command {
        Command::LightOn => (payload == "000" && bytes[1] == b'L').then_some(1),
        Command::LightOff => (payload == "000" && bytes[1] == b'D').then_some(0),
        Command::SetBrightness(_) | Command::GetBrightness => {
            let brightness = u32::try_from(number()?).ok()?;
            if brightness > MAX_BRIGHTNESS {
                return None;
            }
            let letter = if matches!(command, Command::GetBrightness) {
                b'J'
            } else {
                b'B'
            };
            (bytes[1] == letter).then_some(brightness)
        }
        Command::State => {
            if bytes[1] != b'S' {
                return None;
            }
            match bytes[5] {
                b'0' => Some(0),
                b'1' => Some(1),
                _ => None,
            }
        }
        Command::FirmwareVersion => {
            if bytes[1] != b'V' {
                return None;
            }
            u32::try_from(number()?).ok()
        }
    }
}

fn send(link: &mut dyn SerialLink, command: Command) -> DeviceResult<u32> {
    let text = command.text();
    let line = transact(link, &text)?;
    parse(command, &line).ok_or_else(|| invalid_response(&text, &line))
}

/// Artesky flat box (`ArteskyFlatBox`). Light and brightness are read once at connect and
/// then tracked from the commands sent.
#[derive(Default)]
pub(crate) struct Artesky {
    light_on: bool,
    brightness: u32,
}

impl Panel for Artesky {
    fn settings(&self) -> PortSettings {
        SETTINGS
    }

    fn connect(&mut self, link: &mut dyn SerialLink, port: &str) -> DeviceResult<PanelInfo> {
        self.light_on = send(link, Command::State)? == 1;
        self.brightness = send(link, Command::GetBrightness)?;
        let firmware = match send(link, Command::FirmwareVersion) {
            Ok(version) => version.to_string(),
            Err(error) if error.kind == ErrorKind::Disconnected => {
                return Err(error);
            }
            Err(_) => String::new(),
        };
        Ok(PanelInfo {
            caps: FlatDeviceCaps {
                can_set_cover: false,
                can_halt_cover: false,
                can_set_light: true,
                max_brightness: Some(MAX_BRIGHTNESS),
            },
            description: format!("Artesky Flat Box on {port}. Firmware version: {firmware}"),
        })
    }

    fn disconnect(&mut self, link: &mut dyn SerialLink) -> DeviceResult<()> {
        if self.light_on {
            self.set_light(link, false)?;
        }
        Ok(())
    }

    fn status(&mut self, _link: &mut dyn SerialLink) -> DeviceResult<FlatDeviceStatus> {
        Ok(FlatDeviceStatus {
            cover: None,
            calibrator: Some(if self.light_on {
                CalibratorState::Ready
            } else {
                CalibratorState::Off
            }),
            brightness: Some(self.brightness),
        })
    }

    fn set_light(&mut self, link: &mut dyn SerialLink, on: bool) -> DeviceResult<()> {
        let command = if on {
            Command::LightOn
        } else {
            Command::LightOff
        };
        send(link, command)?;
        self.light_on = on;
        Ok(())
    }

    fn set_brightness(&mut self, link: &mut dyn SerialLink, brightness: u32) -> DeviceResult<()> {
        let brightness = brightness.min(MAX_BRIGHTNESS);
        send(link, Command::SetBrightness(brightness))?;
        self.brightness = brightness;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::fake::ScriptLink;

    #[test]
    fn responses() {
        assert_eq!(parse(Command::LightOn, "*L99000"), Some(1));
        assert_eq!(parse(Command::LightOn, "*L99OOO"), None);
        assert_eq!(parse(Command::LightOff, "*D01000"), Some(0));
        assert_eq!(parse(Command::LightOff, "*L01000"), None);
        assert_eq!(parse(Command::GetBrightness, "*J99128"), Some(128));
        assert_eq!(parse(Command::GetBrightness, "*B99128"), None);
        assert_eq!(parse(Command::SetBrightness(1), "*B99256"), None);
        assert_eq!(parse(Command::State, "*S99010"), Some(1));
        assert_eq!(parse(Command::State, "*S99020"), None);
        assert_eq!(parse(Command::FirmwareVersion, "*V99012"), Some(12));
        assert_eq!(parse(Command::State, "S99010"), None);
        assert_eq!(parse(Command::State, ""), None);
    }

    #[test]
    fn transcript() {
        let link = ScriptLink::default();
        link.reply(">SOOO\r", "*S99000\r")
            .reply(">JOOO\r", "*J99050\r")
            .reply(">VOOO\r", "*V99002\r")
            .reply(">LOOO\r", "*L99000\r")
            .reply(">B200\r", "*B99200\r")
            .reply(">DOOO\r", "*D99000\r");
        let mut port = link.clone();
        let mut panel = Artesky::default();
        let info = panel.connect(&mut port, "COM7").unwrap();
        assert!(!info.caps.can_set_cover);
        assert_eq!(
            info.description,
            "Artesky Flat Box on COM7. Firmware version: 2"
        );
        assert_eq!(panel.status(&mut port).unwrap().brightness, Some(50));
        panel.set_light(&mut port, true).unwrap();
        panel.set_brightness(&mut port, 200).unwrap();
        let status = panel.status(&mut port).unwrap();
        assert_eq!(status.calibrator, Some(CalibratorState::Ready));
        assert_eq!(status.brightness, Some(200));
        // Disconnecting switches the light off.
        panel.disconnect(&mut port).unwrap();
        assert!(link.finished());
    }

    #[test]
    fn brightness_failure_fails_connect() {
        let link = ScriptLink::default();
        link.reply(">SOOO\r", "*S99000").reply(">JOOO\r", "*J99XXX");
        let mut port = link.clone();
        assert!(Artesky::default().connect(&mut port, "COM7").is_err());
    }
}
