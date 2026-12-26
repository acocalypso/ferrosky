// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the MLAstroRPA contributors
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-implement/Services/SerialConnectionService.cs (lines, telemetry, error codes)
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-implement/Services/MlastroWebSocketService.cs (JSON frames)
// Ported-From: nina.plugin.MLAstroRPA@f818062d28171c1aa8762943bbc01c03acbd35bd MLAstroRPA-broker/Broker/HardwareAligner.cs (BuildAlignCommand, ArcMinToDms)

//! The two dialects of the controller: text lines over USB and JSON over the WebSocket.

use serde_json::Value;

/// Align commands refused by a soft limit, in the bit field `CmdRf`.
const ALIGN_REFUSED: i64 = 0x04 | 0x08 | 0x40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dialect {
    Serial,
    WebSocket,
}

/// One status report. The position is relative to the home of the controller, in arcminutes.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Telemetry {
    pub(super) state: String,
    pub(super) position: [f64; 2],
    pub(super) homed: bool,
}

impl Telemetry {
    pub(super) fn is_ready(&self) -> bool {
        self.state == "READY"
    }

    /// The controller has ended whatever it did. Any other state may be a motion.
    pub(super) fn is_rest(&self) -> bool {
        matches!(
            self.state.as_str(),
            "READY" | "STOPPED" | "FORCED_STOP" | "ERROR"
        ) || self.state.ends_with("_COMPLETED")
    }
}

/// What a line from the controller says.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Event {
    /// The answer to the handshake, which only an `MLAstro` RPA gives.
    Identified(Option<String>),
    /// The handshake was refused.
    Rejected(String),
    Telemetry(Telemetry),
    /// An align command is done.
    Completed,
    /// A command was not taken.
    Refused(String),
    /// Drivers and axes in error; empty when all is well again.
    Faults(Vec<String>),
    SpeedLevel(u32),
    /// The controller does not serve this connection any more.
    Lost(&'static str),
}

impl Dialect {
    pub(super) fn handshake(self) -> &'static str {
        match self {
            Self::Serial => "[MLAstroRPA-TC]\n",
            Self::WebSocket => {
                "{\"cmd\":\"handshake\",\"data\":{\"key\":\"MLAstroRPA-TC\",\"client\":\"Ferrosky\"}}\n"
            }
        }
    }

    /// Asks for telemetry; over the WebSocket it comes by itself.
    pub(super) fn question(self) -> Option<&'static str> {
        match self {
            Self::Serial => Some("?\n"),
            Self::WebSocket => None,
        }
    }

    pub(super) fn stop(self) -> &'static str {
        match self {
            Self::Serial => "STOP:1\n",
            Self::WebSocket => "{\"cmd\":\"stop\",\"data\":{}}\n",
        }
    }

    /// Hands the control back before the link closes.
    pub(super) fn release(self) -> &'static str {
        match self {
            Self::Serial => "Disconnect\n",
            Self::WebSocket => "{\"cmd\":\"releaseControl\"}\n",
        }
    }

    pub(super) fn speed_level(self, level: u32) -> String {
        match self {
            Self::Serial => format!("SLvl:{level}\n"),
            Self::WebSocket => {
                format!("{{\"cmd\":\"speedLevel\",\"data\":{{\"level\":{level}}}}}\n")
            }
        }
    }

    /// Move both axes by `arcsec` (right and up are positive); zero leaves an axis alone.
    ///
    /// Direction, angle and trigger go in one line: the firmware latches the direction together
    /// with the angle, and sent apart the axes would move in whatever direction was stored before.
    pub(super) fn align(self, arcsec: [i32; 2]) -> String {
        let [azimuth, altitude] = arcsec;
        match self {
            Self::Serial => {
                let part = |axis: &str, arcsec: i32| {
                    let size = arcsec.unsigned_abs();
                    format!(
                        "{axis}ED:{},{axis}EM:{},{axis}ES:{},{axis}Di:{}",
                        size / 3600,
                        size % 3600 / 60,
                        size % 60,
                        u8::from(arcsec > 0)
                    )
                };
                format!("{},{},AAll:1\n", part("Az", azimuth), part("Al", altitude))
            }
            Self::WebSocket => format!(
                "{{\"cmd\":\"align\",\"data\":{{\"ra_error\":{azimuth},\"dec_error\":{altitude},\
                 \"simultaneous\":true}}}}\n"
            ),
        }
    }

    pub(super) fn parse(self, line: &str) -> Vec<Event> {
        match self {
            Self::Serial => parse_line(line),
            Self::WebSocket => parse_message(line),
        }
    }
}

fn completes(line: &str) -> bool {
    ["AAll:COMPLETED", "AzAN:COMPLETED", "AlAN:COMPLETED"]
        .iter()
        .any(|token| line.contains(token))
}

fn parse_line(line: &str) -> Vec<Event> {
    let starts = |start: &str| {
        line.get(..start.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(start))
    };
    let mut events = Vec::new();
    if line.starts_with('<') {
        telemetry(line, &mut events);
    } else if let Some(codes) = line.strip_prefix("ERROR:") {
        return error_codes(codes);
    } else if starts("ok") {
        // Any controller may say `ok`; the firmware version is what this one adds.
        let firmware = line
            .split(',')
            .map(str::trim)
            .find(|part| part.to_ascii_lowercase().starts_with("firmware"));
        if let Some(firmware) = firmware {
            events.push(Event::Identified(version(firmware)));
        }
        return events;
    } else if starts("error") {
        events.push(Event::Refused(line.to_owned()));
        return events;
    }
    if completes(line) {
        events.push(Event::Completed);
    }
    if line.contains("DISCONNECTED") {
        events.push(Event::Lost("the controller ended the connection"));
    } else if line.to_ascii_lowercase().contains("heartbeat timeout") {
        events.push(Event::Lost(
            "the controller missed the status questions and stopped the axes",
        ));
    }
    events
}

/// `firmware 1.13.0` without the word.
fn version(text: &str) -> Option<String> {
    let version = text
        .split_once(|c: char| c.is_whitespace() || c == ':')
        .map_or("", |(_, version)| version.trim());
    (!version.is_empty()).then(|| version.to_owned())
}

/// `<READY|Mpos:0.00000,0.00000|>Home:1,AzPH:0.5,AlPH:-0.25,...`
fn telemetry(line: &str, events: &mut Vec<Event>) {
    let Some((header, data)) = line[1..].split_once('>') else {
        return;
    };
    let field = |name: &str| {
        data.split(',').find_map(|field| {
            let (key, value) = field.split_once(':')?;
            (key.trim() == name).then_some(value.trim())
        })
    };
    let degrees = |text: &str| {
        text.trim()
            .parse::<f64>()
            .ok()
            .filter(|degrees| degrees.is_finite())
    };
    if let Some(level) = field("SLvl").and_then(|level| level.parse().ok()) {
        events.push(Event::SpeedLevel(level));
    }
    let mut parts = header.split('|');
    let state = parts.next().unwrap_or_default().trim();
    let from_home = || Some([degrees(field("AzPH")?)?, degrees(field("AlPH")?)?]);
    if let Some(position) = from_home()
        && !state.is_empty()
    {
        events.push(Event::Telemetry(Telemetry {
            state: state.to_ascii_uppercase(),
            position: position.map(|degrees| degrees * 60.0),
            homed: field("Home") == Some("1"),
        }));
    }
}

/// `Code:value,...`: 1 is a warning, 2 an error.
fn error_codes(codes: &str) -> Vec<Event> {
    let mut faults = Vec::new();
    let mut events = Vec::new();
    for (code, value) in codes.split(',').filter_map(|field| {
        let (code, value) = field.split_once(':')?;
        Some((code.trim(), value.trim().parse::<i64>().ok()?))
    }) {
        if code == "CmdRf" {
            if value & ALIGN_REFUSED != 0 {
                events.push(Event::Refused(
                    "the target is outside the soft limits of the controller".into(),
                ));
            }
        } else if value == 2 {
            faults.push(describe(code).to_owned());
        }
    }
    events.push(Event::Faults(faults));
    events
}

fn describe(code: &str) -> &str {
    match code {
        "Sys" => "system error",
        "AzNC" => "azimuth driver not responding",
        "AlNC" => "altitude driver not responding",
        "AzOT" => "azimuth driver too hot",
        "AlOT" => "altitude driver too hot",
        "AzSA" | "AzSB" => "azimuth motor shorted to ground",
        "AlSA" | "AlSB" => "altitude motor shorted to ground",
        "AzOL" => "azimuth motor not connected",
        "AlOL" => "altitude motor not connected",
        "AzHL" => "azimuth hard limit",
        "AlHL" => "altitude hard limit",
        "AzSL" => "azimuth soft limit",
        "AlSL" => "altitude soft limit",
        code => code,
    }
}

fn parse_message(line: &str) -> Vec<Event> {
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let text = |name: &str| message.get(name).and_then(Value::as_str);
    let reason = || text("reason").unwrap_or("no reason given").to_owned();
    let mut events = Vec::new();
    match text("cmd") {
        Some("handshakeResult") => {
            let accepted = message.get("result").and_then(Value::as_bool) == Some(true);
            events.push(if accepted {
                Event::Identified(
                    text("fw_ver")
                        .map(|firmware| version(firmware).unwrap_or_else(|| firmware.to_owned())),
                )
            } else {
                Event::Rejected(reason())
            });
            return events;
        }
        Some("connectionRejected") => {
            events.push(Event::Rejected(reason()));
            return events;
        }
        Some(notice @ ("controlReleased" | "controlTakenBySerial")) => {
            tracing::warn!(notice, reason = reason(), "MLAstro RPA");
        }
        _ => {}
    }
    if text("status") == Some("locked") {
        events.push(Event::Refused(
            "the controller is controlled over USB".into(),
        ));
    }
    if let Some(alert) = text("alert") {
        tracing::warn!(alert, "MLAstro RPA");
    }
    if let Some(codes) = text("error") {
        events.extend(error_codes(codes.strip_prefix("ERROR:").unwrap_or(codes)));
    }
    let level = message.get("speedLevel").and_then(Value::as_u64);
    if let Some(level) = level.and_then(|level| u32::try_from(level).ok()) {
        events.push(Event::SpeedLevel(level));
    }
    // Frames without a position are notices.
    let degrees = |name: &str| message.get(name).and_then(Value::as_f64);
    if let (Some(azimuth), Some(altitude)) = (degrees("pos_az"), degrees("pos_alt")) {
        let state = text("sys_status").unwrap_or("UNKNOWN").to_ascii_uppercase();
        let completed = state == "ALIGN_COMPLETED";
        events.push(Event::Telemetry(Telemetry {
            state,
            position: [azimuth * 60.0, altitude * 60.0],
            homed: message.get("homed").and_then(Value::as_bool) == Some(true),
        }));
        if completed {
            events.push(Event::Completed);
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(state: &str, position: [f64; 2], homed: bool) -> Event {
        Event::Telemetry(Telemetry {
            state: state.into(),
            position,
            homed,
        })
    }

    #[test]
    fn an_align_command_is_one_line() {
        // 1 deg 2' 3" to the right, 45" down.
        assert_eq!(
            Dialect::Serial.align([3723, -45]),
            "AzED:1,AzEM:2,AzES:3,AzDi:1,AlED:0,AlEM:0,AlES:45,AlDi:0,AAll:1\n"
        );
        assert_eq!(
            Dialect::Serial.align([0, 60]),
            "AzED:0,AzEM:0,AzES:0,AzDi:0,AlED:0,AlEM:1,AlES:0,AlDi:1,AAll:1\n"
        );
        assert_eq!(
            Dialect::WebSocket.align([3723, -45]),
            "{\"cmd\":\"align\",\"data\":{\"ra_error\":3723,\"dec_error\":-45,\
             \"simultaneous\":true}}\n"
        );
        for command in [
            Dialect::WebSocket.handshake().to_owned(),
            Dialect::WebSocket.stop().to_owned(),
            Dialect::WebSocket.release().to_owned(),
            Dialect::WebSocket.speed_level(3),
        ] {
            serde_json::from_str::<Value>(&command).unwrap();
        }
    }

    #[test]
    fn reads_the_text_dialect() {
        let parse = |line| Dialect::Serial.parse(line);
        assert_eq!(
            parse("ok,firmware 1.2.43,SN:1234"),
            [Event::Identified(Some("1.2.43".into()))]
        );
        assert_eq!(parse("ok"), []);
        let status = "<ALIGNING|Mpos:+0.1,-0.2|>Scal:1,SLvl:4,Home:1,AzPH:0.5,AlPH:-0.25";
        assert_eq!(
            parse(status),
            [Event::SpeedLevel(4), at("ALIGNING", [30.0, -15.0], true)]
        );
        assert_eq!(parse("AAll:COMPLETED"), [Event::Completed]);
        assert_eq!(parse("AzAN:COMPLETED"), [Event::Completed]);
        assert_eq!(parse("HOME_COMPLETED"), []);
        assert_eq!(parse("error: busy"), [Event::Refused("error: busy".into())]);
        assert_eq!(
            parse("ERROR:Sys:0,AzNC:2,AlPW:1,CmdRf:0"),
            [Event::Faults(vec!["azimuth driver not responding".into()])]
        );
        assert!(matches!(
            parse("ERROR:CmdRf:8")[..],
            [Event::Refused(_), Event::Faults(_)]
        ));
        assert_eq!(parse("ERROR:CmdRf:16"), [Event::Faults(vec![])]);
        assert!(matches!(parse("DISCONNECTED")[..], [Event::Lost(_)]));
        assert!(matches!(
            parse("Serial heartbeat timeout")[..],
            [Event::Lost(_)]
        ));
        for line in ["", "<", "<READY|>", "<READY|Mpos:1,2|>AzPH:x,AlPH:0"] {
            assert_eq!(parse(line), [], "{line}");
        }
    }

    #[test]
    fn reads_the_json_dialect() {
        let parse = |line| Dialect::WebSocket.parse(line);
        assert_eq!(
            parse(r#"{"cmd":"handshakeResult","result":true,"fw_ver":"firmware 1.13.0"}"#),
            [Event::Identified(Some("1.13.0".into()))]
        );
        assert_eq!(
            parse(r#"{"cmd":"handshakeResult","result":false,"reason":"busy"}"#),
            [Event::Rejected("busy".into())]
        );
        assert_eq!(
            parse(r#"{"sys_status":"READY","pos_az":0.5,"pos_alt":0,"homed":false}"#),
            [at("READY", [30.0, 0.0], false)]
        );
        assert_eq!(
            parse(r#"{"sys_status":"ALIGN_COMPLETED","pos_az":0,"pos_alt":0}"#),
            [at("ALIGN_COMPLETED", [0.0, 0.0], false), Event::Completed]
        );
        // A missing state is not taken for a rest.
        assert_eq!(
            parse(r#"{"pos_az":0,"pos_alt":0}"#),
            [at("UNKNOWN", [0.0, 0.0], false)]
        );
        assert_eq!(parse(r#"{"sys_status":"STOPPED"}"#), []);
        assert_eq!(
            parse(r#"{"fw_ver":"firmware 1.13.0","speedLevel":2}"#),
            [Event::SpeedLevel(2)]
        );
        assert_eq!(
            parse(r#"{"log":"x","error":"ERROR:AlHL:2"}"#),
            [Event::Faults(vec!["altitude hard limit".into()])]
        );
        assert_eq!(parse("not json"), []);
    }
}
