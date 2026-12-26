// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/FlatDeviceSDKs/PegasusAstroSDK/FlatMasterCommands.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/FlatDeviceSDKs/PegasusAstroSDK/FlatMasterResponses.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/FlatDeviceSDKs/PegasusAstroSDK/PegasusFlatMaster.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFlatDevice/PegasusAstroFlatMaster.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/FlatDevice/FlatmasterCommandTest.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/FlatDevice/PegasusResponseTest.cs

//! Pegasus Astro `FlatMaster`: `\n`-terminated text commands, brightness 20..=220 sent
//! inverted.

use std::time::Duration;

use ferrosky_core::error::{DeviceResult, ErrorKind};
use ferrosky_equipment::{CalibratorState, FlatDeviceCaps, FlatDeviceStatus};

use super::{Panel, PanelInfo};
use crate::link::{PortSettings, SerialLink, invalid_response, transact};

/// Port settings: 500 ms timeouts.
pub(crate) const SETTINGS: PortSettings = PortSettings {
    timeout: Duration::from_millis(500),
    rts_delay: None,
};

/// Lowest brightness.
pub(crate) const MIN_BRIGHTNESS: u32 = 20;
/// Highest brightness.
pub(crate) const MAX_BRIGHTNESS: u32 = 220;

/// A `FlatMaster` command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Status,
    FirmwareVersion,
    OnOff(bool),
    /// Raw (already inverted) brightness value.
    SetBrightness(u32),
}

impl Command {
    pub(crate) fn text(self) -> String {
        match self {
            Self::Status => "#\n".into(),
            Self::FirmwareVersion => "V\n".into(),
            Self::OnOff(on) => format!("E:{}\n", u8::from(on)),
            Self::SetBrightness(value) => format!("L:{value:03}\n"),
        }
    }
}

/// A valid response.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Reply {
    /// The command was acknowledged.
    Ack,
    /// Firmware version.
    Version(f64),
}

/// Parse the response to `command`.
pub(crate) fn parse(command: Command, response: &str) -> Option<Reply> {
    if response.is_empty() {
        return None;
    }
    match command {
        Command::Status => (response == "OK_FM").then_some(Reply::Ack),
        Command::FirmwareVersion => {
            let version = response.strip_prefix("V:")?;
            let value = if version.eq_ignore_ascii_case("nan") {
                f64::NAN
            } else {
                version.trim().parse().ok()?
            };
            Some(Reply::Version(value))
        }
        Command::OnOff(_) => response.starts_with("E:").then_some(Reply::Ack),
        Command::SetBrightness(_) => response.starts_with("L:").then_some(Reply::Ack),
    }
}

fn send(link: &mut dyn SerialLink, command: Command) -> DeviceResult<Reply> {
    let text = command.text();
    let line = transact(link, &text)?;
    parse(command, &line).ok_or_else(|| invalid_response(&text, &line))
}

/// Pegasus Astro `FlatMaster` (`PegasusAstroFlatMaster`). The device cannot be queried, so
/// light and brightness are tracked from the commands sent.
#[derive(Default)]
pub(crate) struct FlatMaster {
    light_on: bool,
    brightness: u32,
}

impl Panel for FlatMaster {
    fn settings(&self) -> PortSettings {
        SETTINGS
    }

    fn connect(&mut self, link: &mut dyn SerialLink, port: &str) -> DeviceResult<PanelInfo> {
        send(link, Command::Status)?;
        let firmware = match send(link, Command::FirmwareVersion) {
            Ok(Reply::Version(version)) => version.to_string(),
            Err(error) if error.kind == ErrorKind::Disconnected => return Err(error),
            Ok(Reply::Ack) | Err(_) => String::new(),
        };
        // Start from a known state: lowest brightness, light off.
        self.set_brightness(link, MIN_BRIGHTNESS)?;
        self.set_light(link, false)?;
        Ok(PanelInfo {
            caps: FlatDeviceCaps {
                can_set_cover: false,
                can_halt_cover: false,
                can_set_light: true,
                max_brightness: Some(MAX_BRIGHTNESS),
            },
            description: format!("FlatMaster on port {port}. Firmware version: {firmware}"),
        })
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
        send(link, Command::OnOff(on))?;
        self.light_on = on;
        Ok(())
    }

    fn set_brightness(&mut self, link: &mut dyn SerialLink, brightness: u32) -> DeviceResult<()> {
        let brightness = brightness.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
        send(
            link,
            Command::SetBrightness(MAX_BRIGHTNESS - brightness + MIN_BRIGHTNESS),
        )?;
        self.brightness = brightness;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::fake::ScriptLink;

    #[test]
    fn command_strings() {
        assert_eq!(Command::Status.text(), "#\n");
        assert_eq!(Command::FirmwareVersion.text(), "V\n");
        assert_eq!(Command::SetBrightness(100).text(), "L:100\n");
        assert_eq!(Command::OnOff(true).text(), "E:1\n");
        assert_eq!(Command::OnOff(false).text(), "E:0\n");
    }

    #[test]
    fn responses() {
        for (command, response) in [
            (Command::Status, "OK_FM"),
            (Command::OnOff(false), "E:0"),
            (Command::OnOff(true), "E:1"),
            (Command::SetBrightness(20), "L:20"),
        ] {
            assert!(parse(command, response).is_some(), "{response}");
        }
        for command in [
            Command::Status,
            Command::OnOff(true),
            Command::SetBrightness(1),
        ] {
            assert_eq!(parse(command, "ERR"), None);
            assert_eq!(parse(command, ""), None);
        }
        assert_eq!(
            parse(Command::FirmwareVersion, "V:1.3"),
            Some(Reply::Version(1.3))
        );
        assert_eq!(parse(Command::FirmwareVersion, "V:XXX"), None);
        assert_eq!(parse(Command::FirmwareVersion, ""), None);
    }

    #[test]
    fn transcript_with_inverted_brightness() {
        let link = ScriptLink::default();
        link.reply("#\n", "OK_FM")
            .reply("V\n", "V:1.3")
            .reply("L:220\n", "L:220")
            .reply("E:0\n", "E:0")
            .reply("E:1\n", "E:1")
            .reply("L:040\n", "L:40")
            .reply("L:220\n", "L:220");
        let mut port = link.clone();
        let mut panel = FlatMaster::default();
        let info = panel.connect(&mut port, "/dev/ttyUSB1").unwrap();
        assert_eq!(
            info.description,
            "FlatMaster on port /dev/ttyUSB1. Firmware version: 1.3"
        );
        assert_eq!(info.caps.max_brightness, Some(220));
        panel.set_light(&mut port, true).unwrap();
        panel.set_brightness(&mut port, 200).unwrap();
        assert_eq!(panel.status(&mut port).unwrap().brightness, Some(200));
        // Below the minimum is clamped to 20, which is sent as 220.
        panel.set_brightness(&mut port, 0).unwrap();
        assert_eq!(panel.status(&mut port).unwrap().brightness, Some(20));
        assert_eq!(
            link.writes()[..2],
            [
                "#
", "V
"
            ]
        );
        assert!(link.finished());
    }

    #[test]
    fn wrong_status_fails_connect() {
        let link = ScriptLink::default();
        link.reply("#\n", "ERR");
        let mut port = link.clone();
        assert!(FlatMaster::default().connect(&mut port, "COM3").is_err());
    }
}
