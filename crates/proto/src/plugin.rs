// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plugin channel messages (P1, T167) and the plugin event payloads (`plugin.state`,
//! `plugin.log`).
//!
//! # Framing
//!
//! The channel is a Unix domain socket (`<runtime>/plugins/<id>.sock`) or a Windows named pipe
//! (`\\.\pipe\ferrosky-<instance>-plugin-<id>`) whose path the daemon passes to the plugin in
//! `FERROSKY_PLUGIN_CHANNEL`. The daemon listens; the plugin connects.
//!
//! Every message is one frame: a `u32` little-endian length followed by that many bytes of UTF-8
//! JSON. A frame is at most [`MAX_FRAME_LEN`] bytes. Messages are JSON objects tagged by `type`
//! (camelCase). Unknown fields are ignored, so later protocol revisions can add optional fields.
//!
//! # Handshake
//!
//! 1. The plugin sends [`PluginMessage::Hello`] with [`PLUGIN_PROTOCOL`], its manifest id and
//!    version.
//! 2. The daemon answers [`DaemonMessage::Welcome`] (with the heartbeat interval) or
//!    [`DaemonMessage::Refused`] and closes the channel. A protocol, id or version mismatch is
//!    refused.
//! 3. The plugin sends [`PluginMessage::Register`] with the extensions it actually provides and
//!    then [`PluginMessage::Health`] at least every `heartbeatMs`. Three missed heartbeats make the
//!    daemon restart the plugin.
//!
//! # Requests
//!
//! Daemon requests ([`DaemonMessage::Request`], [`DaemonMessage::RunInstruction`],
//! [`DaemonMessage::EvaluateTrigger`]) carry a correlation `id` (unique per channel). The plugin
//! answers with the same `id` ([`PluginMessage::Response`], [`PluginMessage::InstructionProgress`]
//! / [`PluginMessage::InstructionResult`], [`PluginMessage::TriggerResult`]). Proxied routes time
//! out after 30 s. An instruction has no time limit, but must send its result within 10 s after
//! [`DaemonMessage::CancelInstruction`]. A trigger has 2 s to answer; then it does not fire.
//!
//! Frame data never passes through the channel: frame streams use shared memory.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use utoipa::ToSchema;

/// Version of the plugin channel protocol this daemon speaks (`pluginProtocol` in the
/// capabilities).
pub const PLUGIN_PROTOCOL: u32 = 1;

/// Largest channel frame (the JSON text after the length prefix), 1 MiB.
pub const MAX_FRAME_LEN: usize = 1024 * 1024;

/// Largest proxied request or response body in bytes (720 KiB).
///
/// Bodies travel base64-encoded inside a frame, so this keeps a full body plus headers below
/// [`MAX_FRAME_LEN`].
pub const MAX_BODY_LEN: usize = 720 * 1024;

/// Most headers forwarded with a proxied request or response.
pub const MAX_HEADERS: usize = 32;

/// Feature of [`Welcome::features`]: the daemon takes [`PluginMessage::SaveSettings`].
pub const FEATURE_SAVE_SETTINGS: &str = "saveSettings";

/// Default heartbeat interval in milliseconds (10 s).
pub const DEFAULT_HEARTBEAT_MS: u64 = 10_000;

/// Messages from a plugin to the daemon.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PluginMessage {
    /// First message after connecting.
    Hello(Hello),
    /// The extensions the plugin actually provides.
    Register(Register),
    /// Heartbeat with an optional health report.
    Health(Health),
    /// Publishes the event `plugin.<id>.<name>` on the daemon's event stream.
    Event(PluginEventMessage),
    /// Answer to a proxied [`DaemonMessage::Request`].
    Response(ProxyResponse),
    /// Progress of a running instruction.
    InstructionProgress(InstructionProgress),
    /// Final result of an instruction.
    InstructionResult(InstructionResult),
    /// Answer to [`DaemonMessage::EvaluateTrigger`].
    TriggerResult(TriggerResult),
    /// Asks for the frames of a camera in shared memory.
    OpenFrameStream(OpenFrameStream),
    /// Ends a frame stream.
    CloseFrameStream(CloseFrameStream),
    /// Changes the plugin's own settings section. Only for a daemon that lists
    /// [`FEATURE_SAVE_SETTINGS`]: an older one closes the channel on an unknown message.
    SaveSettings(SaveSettings),
}

/// Messages from the daemon to a plugin.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DaemonMessage {
    /// The handshake was accepted.
    Welcome(Welcome),
    /// The handshake was refused; the daemon closes the channel.
    Refused(Refused),
    /// A proxied HTTP request for one of the plugin's routes.
    Request(ProxyRequest),
    /// Runs a sequencer instruction provided by the plugin.
    RunInstruction(RunInstruction),
    /// Cancels a running instruction.
    CancelInstruction(CancelInstruction),
    /// Asks a trigger whether it fires.
    EvaluateTrigger(EvaluateTrigger),
    /// The plugin's settings section changed.
    SettingsChanged(SettingsChanged),
    /// Answer to [`PluginMessage::OpenFrameStream`]: the stream is available in shared memory.
    FrameStreamOffer(FrameStreamOffer),
    /// Answer to [`PluginMessage::OpenFrameStream`]: there will be no stream.
    FrameStreamRefused(FrameStreamRefused),
    /// New frames are in the ring.
    FrameAvailable(FrameAvailable),
    /// The stream ended.
    FrameStreamEnded(FrameStreamEnded),
    /// Answer to [`PluginMessage::SaveSettings`].
    SettingsSaved(SettingsSaved),
    /// The plugin should finish its work and exit; it is killed after a grace period.
    Shutdown(Shutdown),
}

/// `hello`: the plugin introduces itself.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    /// Protocol version the plugin speaks.
    pub protocol: u32,
    /// Plugin id from its manifest.
    pub manifest_id: String,
    /// Plugin version from its manifest.
    pub version: String,
}

/// `welcome`: the daemon accepted the handshake.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    /// Protocol version of the daemon.
    pub protocol: u32,
    /// The plugin sends [`PluginMessage::Health`] at least this often.
    pub heartbeat_ms: u64,
    /// Version of the daemon.
    pub daemon_version: String,
    /// Optional messages the daemon understands, such as [`FEATURE_SAVE_SETTINGS`].
    #[serde(default)]
    pub features: Vec<String>,
}

/// `refused`: why the daemon refused the handshake.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Refused {
    /// Stable reason id (`plugin-incompatible`, `plugin-unknown`, ...).
    pub reason: String,
    /// Human-readable explanation.
    pub message: String,
}

/// `register`: the extensions the plugin provides (a subset of its manifest).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Register {
    /// Instruction kinds served.
    pub instructions: Vec<String>,
    /// Trigger kinds served.
    pub triggers: Vec<String>,
    /// The plugin serves its settings section.
    pub settings: bool,
    /// Ids of the UI panels served.
    pub panels: Vec<String>,
    /// Route paths (relative to `/plugins/{id}/api`) served.
    pub routes: Vec<String>,
}

/// `health`: heartbeat.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Health {
    /// The plugin works normally.
    pub ok: bool,
    /// Optional status text.
    pub message: Option<String>,
}

/// `event`: a plugin event.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginEventMessage {
    /// Event name: `[A-Za-z0-9_.-]{1,64}`. Published as `plugin.<id>.<name>`.
    pub name: String,
    /// Payload.
    #[serde(default)]
    pub data: Value,
}

/// `request`: a proxied HTTP request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProxyRequest {
    /// Correlation id.
    pub id: u64,
    /// HTTP method (upper case).
    pub method: String,
    /// Path below `/api/v1/plugins/{id}/api`, starting with `/`.
    pub path: String,
    /// Raw query string without `?`.
    #[serde(default)]
    pub query: Option<String>,
    /// Forwarded headers (lower-case names; a subset: content type, accept, language). At most
    /// [`MAX_HEADERS`].
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Base64 (standard alphabet) body, at most [`MAX_BODY_LEN`] bytes decoded.
    #[serde(default)]
    pub body: Option<String>,
}

/// `response`: the answer to a proxied request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProxyResponse {
    /// Correlation id of the request.
    pub id: u64,
    /// HTTP status code.
    pub status: u16,
    /// Response headers (lower-case names). At most [`MAX_HEADERS`].
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Base64 (standard alphabet) body, at most [`MAX_BODY_LEN`] bytes decoded.
    #[serde(default)]
    pub body: Option<String>,
}

/// `runInstruction`: run a sequencer item of the plugin.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunInstruction {
    /// Correlation id.
    pub id: u64,
    /// Instruction kind (without the `plugin.<id>.` prefix).
    pub kind: String,
    /// Item settings.
    #[serde(default)]
    pub settings: Value,
    /// Execution context: `{runId, containerId, itemId, target, filter}`. `target` is
    /// `{name, coordinates}` or `null`, `filter` is `{id, name, slot}` or `null`.
    #[serde(default)]
    pub context: Value,
}

/// `cancelInstruction`: cancel a running instruction.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CancelInstruction {
    /// Correlation id of the [`RunInstruction`].
    pub id: u64,
}

/// `instructionProgress`: progress of a running instruction.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstructionProgress {
    /// Correlation id of the [`RunInstruction`].
    pub id: u64,
    /// Completion fraction in `0..=1`, if known.
    #[serde(default)]
    pub fraction: Option<f64>,
    /// Status text.
    #[serde(default)]
    pub message: Option<String>,
}

/// Final status of an instruction.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum InstructionStatus {
    /// Finished successfully.
    Succeeded,
    /// Failed (an instruction error, never a daemon error).
    Failed,
    /// Stopped after [`DaemonMessage::CancelInstruction`].
    Cancelled,
}

/// `instructionResult`: final result of an instruction.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstructionResult {
    /// Correlation id of the [`RunInstruction`].
    pub id: u64,
    /// Outcome.
    pub status: InstructionStatus,
    /// Error text when failed.
    #[serde(default)]
    pub message: Option<String>,
    /// Optional result data.
    #[serde(default)]
    pub data: Value,
}

/// `evaluateTrigger`: ask whether a trigger fires.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateTrigger {
    /// Correlation id.
    pub id: u64,
    /// Trigger kind (without the `plugin.<id>.` prefix).
    pub kind: String,
    /// Trigger settings.
    #[serde(default)]
    pub settings: Value,
    /// Context of the item that is about to run, as in [`RunInstruction::context`], with
    /// `triggerId`, `itemKind` and `phase` (`before`).
    #[serde(default)]
    pub context: Value,
}

/// `triggerResult`: answer to [`EvaluateTrigger`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TriggerResult {
    /// Correlation id of the [`EvaluateTrigger`].
    pub id: u64,
    /// The trigger fires.
    pub fire: bool,
    /// Error text when the evaluation failed.
    #[serde(default)]
    pub message: Option<String>,
}

/// `settingsChanged`: the values of the plugin's settings section, sent after `register` and after
/// every change. Secrets are included, so a plugin must not log them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SettingsChanged {
    /// The section's values.
    #[serde(default)]
    pub values: Value,
}

/// The camera of a frame stream.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum FrameStreamCamera {
    /// The imaging camera.
    #[default]
    Camera,
    /// The guide camera.
    GuideCamera,
}

/// Part of the sensor in binned pixels.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrameStreamRoi {
    /// Left.
    pub x: u32,
    /// Top.
    pub y: u32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// `openFrameStream`: run the camera and hand over its frames. Needs the permission `frameStream`
/// and the camera in `devices`. The camera is taken for the plugin until the stream ends.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OpenFrameStream {
    /// Correlation id; the answer carries it.
    pub id: u64,
    /// The camera.
    #[serde(default)]
    pub camera: FrameStreamCamera,
    /// Exposure time of a frame in seconds.
    pub exposure_s: f64,
    /// Gain; unchanged without it.
    #[serde(default)]
    pub gain: Option<i32>,
    /// Camera offset; unchanged without it. A daemon before 0.2.18 ignores it.
    #[serde(default)]
    pub offset: Option<i32>,
    /// USB limit of the camera; unchanged without it. A daemon before 0.2.18 ignores it.
    #[serde(default)]
    pub usb_limit: Option<i32>,
    /// Binning, 1 without it.
    #[serde(default)]
    pub binning: Option<u8>,
    /// Part of the sensor; all of it without it.
    #[serde(default)]
    pub roi: Option<FrameStreamRoi>,
}

/// `closeFrameStream`: end a stream. The daemon answers with [`FrameStreamEnded`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CloseFrameStream {
    /// Stream id.
    pub stream: String,
}

/// `frameStreamOffer`: a frame stream the plugin may read with `ferrosky-framering`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrameStreamOffer {
    /// Correlation id of the [`OpenFrameStream`].
    pub id: u64,
    /// Stream id.
    pub stream: String,
    /// Shared-memory region name.
    pub region: String,
    /// Number of slots.
    pub slots: u32,
    /// Size of one slot in bytes.
    pub slot_size: u64,
}

/// `frameStreamRefused`: why there is no stream.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrameStreamRefused {
    /// Correlation id of the [`OpenFrameStream`].
    pub id: u64,
    /// Stable reason id (`plugin-permission-denied`, `device-not-connected`, `resource-busy`,
    /// `invalid-request`, ...).
    pub reason: String,
    /// Explanation in English.
    pub message: String,
}

/// `frameAvailable`: the ring holds frames up to `seq`. One message can stand for several frames.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrameAvailable {
    /// Stream id.
    pub stream: String,
    /// Number of the newest frame.
    pub seq: u64,
}

/// `frameStreamEnded`: no more frames. The frames in the ring can still be read.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrameStreamEnded {
    /// Stream id.
    pub stream: String,
    /// What went wrong; `null` when the plugin or the user ended the stream.
    #[serde(default)]
    pub error: Option<String>,
    /// Stable reason id of `error`; a daemon before 0.2.18 sends none.
    #[serde(default)]
    pub reason: Option<String>,
}

/// `saveSettings`: merge `values` (RFC 7396) into the plugin's section of the active profile.
/// The daemon answers [`DaemonMessage::SettingsSaved`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SaveSettings {
    /// Correlation id; the answer carries it.
    pub id: u64,
    /// Members to change; `null` removes one, a member left out stays.
    pub values: Value,
}

/// `settingsSaved`: the outcome of [`SaveSettings`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSaved {
    /// Correlation id of the [`SaveSettings`].
    pub id: u64,
    /// Stable reason id when nothing was saved (`invalid-request`, `not-supported`, ...).
    #[serde(default)]
    pub reason: Option<String>,
    /// Explanation in English when nothing was saved.
    #[serde(default)]
    pub message: Option<String>,
}

/// `shutdown`: finish and exit.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Shutdown {
    /// The plugin is killed after this many milliseconds.
    pub grace_ms: u64,
}

/// Lifecycle state of a plugin process.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "camelCase")]
pub enum PluginRunState {
    /// Not running.
    #[default]
    Stopped,
    /// Being started, or waiting for a restart after a crash.
    Starting,
    /// Running and connected.
    Running,
    /// Being stopped.
    Stopping,
    /// Stopped after too many crashes or a refused handshake; needs a manual start.
    Failed,
}

/// `plugin.state` event payload (state key: plugin id).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginStateEvent {
    /// Plugin id.
    pub id: String,
    /// State.
    pub state: PluginRunState,
    /// Active version.
    pub version: Option<String>,
    /// Process id while a process exists.
    pub pid: Option<u32>,
    /// Crashes counted in the current 10-minute window.
    pub crashes: u32,
    /// Milliseconds until the next restart attempt, while waiting after a crash.
    pub restart_in_ms: Option<u64>,
    /// Last error (crash, refused handshake, missed heartbeats).
    pub error: Option<String>,
}

/// Output stream of a plugin process.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PluginLogStream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// `plugin.log` event payload (opt-in, rate-limited).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginLogEvent {
    /// Plugin id.
    pub id: String,
    /// Stream.
    pub stream: PluginLogStream,
    /// Output line (truncated to 4 KiB).
    pub line: String,
    /// Lines dropped by the rate limit since the previous event.
    pub dropped: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[allow(clippy::many_single_char_names)]
    fn messages_are_tagged_camel_case() {
        let m = PluginMessage::Hello(Hello {
            protocol: PLUGIN_PROTOCOL,
            manifest_id: "demo-plugin".into(),
            version: "1.0.0".into(),
        });
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(
            v,
            json!({"type": "hello", "protocol": 1, "manifestId": "demo-plugin", "version": "1.0.0"})
        );
        assert_eq!(serde_json::from_value::<PluginMessage>(v).unwrap(), m);

        let d = DaemonMessage::Shutdown(Shutdown { grace_ms: 5000 });
        assert_eq!(
            serde_json::to_value(&d).unwrap(),
            json!({"type": "shutdown", "graceMs": 5000})
        );
        let p: PluginMessage = serde_json::from_value(
            json!({"type": "instructionProgress", "id": 3, "fraction": 0.5, "extra": true}),
        )
        .unwrap();
        assert!(matches!(
            p,
            PluginMessage::InstructionProgress(InstructionProgress { id: 3, .. })
        ));
        let h: PluginMessage = serde_json::from_value(json!({"type": "health"})).unwrap();
        assert_eq!(h, PluginMessage::Health(Health::default()));
    }

    #[test]
    fn every_plugin_message_round_trips() {
        let plugin = [
            PluginMessage::Register(Register {
                instructions: vec!["a".into()],
                ..Register::default()
            }),
            PluginMessage::Event(PluginEventMessage {
                name: "fps".into(),
                data: json!({"fps": 30}),
            }),
            PluginMessage::Response(ProxyResponse {
                id: 1,
                status: 200,
                headers: BTreeMap::new(),
                body: Some("e30=".into()),
            }),
            PluginMessage::InstructionResult(InstructionResult {
                id: 2,
                status: InstructionStatus::Failed,
                message: Some("x".into()),
                data: Value::Null,
            }),
            PluginMessage::TriggerResult(TriggerResult {
                id: 4,
                fire: true,
                message: None,
            }),
            PluginMessage::OpenFrameStream(OpenFrameStream {
                id: 5,
                camera: FrameStreamCamera::GuideCamera,
                exposure_s: 0.005,
                gain: Some(100),
                offset: Some(8),
                usb_limit: None,
                binning: None,
                roi: Some(FrameStreamRoi {
                    x: 1,
                    y: 2,
                    width: 640,
                    height: 480,
                }),
            }),
            PluginMessage::CloseFrameStream(CloseFrameStream { stream: "s".into() }),
            PluginMessage::SaveSettings(SaveSettings {
                id: 6,
                values: json!({"level": 3}),
            }),
        ];
        for m in plugin {
            let text = serde_json::to_string(&m).unwrap();
            assert_eq!(serde_json::from_str::<PluginMessage>(&text).unwrap(), m);
        }
    }

    #[test]
    fn every_daemon_message_round_trips() {
        let daemon = [
            DaemonMessage::Welcome(Welcome {
                protocol: 1,
                heartbeat_ms: DEFAULT_HEARTBEAT_MS,
                daemon_version: "0.2.0".into(),
                features: vec![FEATURE_SAVE_SETTINGS.into()],
            }),
            DaemonMessage::Refused(Refused {
                reason: "plugin-incompatible".into(),
                message: "x".into(),
            }),
            DaemonMessage::Request(ProxyRequest {
                id: 1,
                method: "GET".into(),
                path: "/x".into(),
                query: None,
                headers: BTreeMap::new(),
                body: None,
            }),
            DaemonMessage::RunInstruction(RunInstruction {
                id: 2,
                kind: "k".into(),
                settings: json!({}),
                context: json!({}),
            }),
            DaemonMessage::CancelInstruction(CancelInstruction { id: 2 }),
            DaemonMessage::EvaluateTrigger(EvaluateTrigger {
                id: 3,
                kind: "t".into(),
                settings: Value::Null,
                context: Value::Null,
            }),
            DaemonMessage::SettingsChanged(SettingsChanged { values: json!({}) }),
            DaemonMessage::FrameStreamRefused(FrameStreamRefused {
                id: 5,
                reason: "resource-busy".into(),
                message: "x".into(),
            }),
            DaemonMessage::FrameAvailable(FrameAvailable {
                stream: "s".into(),
                seq: 9,
            }),
            DaemonMessage::FrameStreamEnded(FrameStreamEnded {
                stream: "s".into(),
                error: None,
                reason: None,
            }),
            DaemonMessage::FrameStreamOffer(FrameStreamOffer {
                id: 5,
                stream: "s".into(),
                region: "r".into(),
                slots: 8,
                slot_size: 1024,
            }),
        ];
        for m in daemon {
            let text = serde_json::to_string(&m).unwrap();
            assert_eq!(serde_json::from_str::<DaemonMessage>(&text).unwrap(), m);
        }
    }

    #[test]
    fn event_payloads() {
        let s = PluginStateEvent {
            id: "demo".into(),
            state: PluginRunState::Failed,
            version: Some("1.0.0".into()),
            pid: None,
            crashes: 3,
            restart_in_ms: None,
            error: Some("crashed".into()),
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["state"], "failed");
        assert_eq!(v["restartInMs"], Value::Null);
        assert_eq!(
            serde_json::to_value(PluginLogStream::Stderr).unwrap(),
            "stderr"
        );
    }
}
