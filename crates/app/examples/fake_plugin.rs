// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A fake plugin for the plugin host tests (`crates/app/tests/plugins.rs`).
//!
//! It speaks the plugin channel protocol. Its behaviour comes from the file `mode` in its working
//! directory (the package's version directory), one `key=value` per line:
//!
//! - `version=<semver>`: the version sent in `hello` (must match `plugin.toml`);
//! - `mode=normal|crash|bad-protocol|ignore-shutdown|silent`;
//! - `spam=<bytes>`: write that many bytes of output lines before connecting;
//! - `instructions=<kind,...>`, `triggers=<kind,...>`, `settings=true`: registered extensions.
//!
//! Instructions act by their kind: `go` reports progress and succeeds, `fail` fails, `die` exits
//! the process, `wait` runs until it is cancelled and `stuck` never answers. Of the triggers,
//! `due` answers its setting `fire`, `broken` reports an error and `slow` never answers. The path
//! `/state` answers the received calls and settings, with the length of the secret `apiKey` only.
//!
//! Proxied requests are echoed as JSON; the path `/crash` exits the process without answering
//! and `/event` publishes the plugin event `ping`. `/token` answers the plugin's own API token (a real
//! plugin must never do that) and `/refuse` answers 418 with a plain text body. `/stream` sends its
//! body as `openFrameStream`, `/stream-close` ends the stream, and `/stream-state` answers what
//! happened to it: the messages, the frames read from the ring and the dropped ones.

use std::collections::{BTreeMap, HashMap};

use base64::Engine as _;
use ferrosky_app::plugins::channel::{connect, read_message, write_message};
use ferrosky_proto::plugin::{
    CloseFrameStream, DaemonMessage, Health, Hello, InstructionProgress, InstructionResult,
    InstructionStatus, PLUGIN_PROTOCOL, PluginEventMessage, PluginMessage, ProxyResponse, Register,
    TriggerResult,
};
use std::time::Duration;

/// What the plugin knows about its frame stream.
#[derive(Default)]
struct StreamState {
    id: String,
    log: Vec<String>,
    reader: Option<ferrosky_framering::Reader>,
    pixels: Vec<u16>,
    frames: u64,
    last: ferrosky_framering::FrameInfo,
    /// The time of the exposures went back.
    disorder: bool,
}

impl StreamState {
    fn read(&mut self) {
        let Some(reader) = &mut self.reader else {
            return;
        };
        while let Some(info) = reader.read_next(&mut self.pixels) {
            self.disorder |= info.timestamp_ns < self.last.timestamp_ns;
            self.last = info;
            self.frames += 1;
        }
    }

    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "log": self.log,
            "frames": self.frames,
            "dropped": self.reader.as_ref().map(ferrosky_framering::Reader::dropped),
            "size": [self.last.width, self.last.height],
            "roi": [self.last.roi_x, self.last.roi_y],
            "pixels": self.pixels.len(),
            "bright": self.pixels.iter().any(|p| *p > 0),
            "disorder": self.disorder,
        })
    }
}

fn config() -> HashMap<String, String> {
    std::fs::read_to_string("mode")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

#[tokio::main(flavor = "current_thread")]
#[allow(clippy::too_many_lines)] // A linear test script.
async fn main() {
    let cfg = config();
    let mode = cfg.get("mode").map_or("normal", String::as_str).to_owned();
    let version = cfg.get("version").cloned().unwrap_or_default();
    let id = std::env::var("FERROSKY_PLUGIN_ID").unwrap_or_default();
    let address = std::env::var("FERROSKY_PLUGIN_CHANNEL").unwrap_or_default();
    println!("fake plugin started: {id} {version} mode {mode}");
    eprintln!(
        "data dir {}",
        std::env::var("FERROSKY_PLUGIN_DATA").unwrap_or_default()
    );
    if let Some(spam) = cfg.get("spam").and_then(|s| s.parse::<usize>().ok()) {
        let line = "s".repeat(99);
        for _ in 0..spam / 100 {
            println!("{line}");
        }
    }
    if mode == "crash" {
        eprintln!("crashing on purpose");
        std::process::exit(3);
    }
    let stream = match connect(&address).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot connect to {address}: {e}");
            std::process::exit(2);
        }
    };
    let (mut rd, mut wr) = tokio::io::split(stream);
    let protocol = if mode == "bad-protocol" {
        PLUGIN_PROTOCOL + 98
    } else {
        PLUGIN_PROTOCOL
    };
    write_message(
        &mut wr,
        &PluginMessage::Hello(Hello {
            protocol,
            manifest_id: id.clone(),
            version: version.clone(),
        }),
    )
    .await
    .unwrap_or_else(|e| {
        eprintln!("cannot send hello: {e}");
        std::process::exit(2);
    });
    let heartbeat = match read_message::<DaemonMessage, _>(&mut rd).await {
        Ok(Some(DaemonMessage::Welcome(w))) => Duration::from_millis(w.heartbeat_ms.max(30)),
        other => {
            eprintln!("handshake failed: {other:?}");
            std::process::exit(4);
        }
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel::<PluginMessage>(64);
    tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if write_message(&mut wr, &m).await.is_err() {
                break;
            }
        }
    });
    let kinds = |key: &str| -> Vec<String> {
        let kinds = cfg.get(key).map_or("", String::as_str);
        kinds
            .split(',')
            .filter(|kind| !kind.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let _ = tx
        .send(PluginMessage::Register(Register {
            instructions: kinds("instructions"),
            triggers: kinds("triggers"),
            settings: cfg.contains_key("settings"),
            routes: vec!["/echo".into()],
            panels: vec!["main".into()],
        }))
        .await;
    if mode != "silent" {
        let beat = tx.clone();
        tokio::spawn(async move {
            loop {
                if beat
                    .send(PluginMessage::Health(Health {
                        ok: true,
                        message: None,
                    }))
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(heartbeat / 3).await;
            }
        });
    }
    let mut calls: Vec<serde_json::Value> = Vec::new();
    let mut settings = serde_json::Value::Null;
    let mut waiting = std::collections::HashSet::new();
    let mut stream = StreamState::default();
    loop {
        let Ok(Some(msg)) = read_message::<DaemonMessage, _>(&mut rd).await else {
            println!("channel closed");
            std::process::exit(0);
        };
        match msg {
            DaemonMessage::Request(r) => {
                if r.path == "/crash" {
                    eprintln!("crash requested");
                    std::process::exit(5);
                }
                if r.path == "/event" {
                    let _ = tx
                        .send(PluginMessage::Event(PluginEventMessage {
                            name: "ping".into(),
                            data: serde_json::json!({"n": 1}),
                        }))
                        .await;
                }
                let wish = match r.path.as_str() {
                    "/stream" => {
                        let body = r.body.as_deref().unwrap_or_default();
                        let body = base64::engine::general_purpose::STANDARD
                            .decode(body)
                            .unwrap_or_default();
                        serde_json::from_slice(&body)
                            .ok()
                            .map(PluginMessage::OpenFrameStream)
                    }
                    "/stream-close" => Some(PluginMessage::CloseFrameStream(CloseFrameStream {
                        stream: stream.id.clone(),
                    })),
                    _ => None,
                };
                if let Some(wish) = wish {
                    let _ = tx.send(wish).await;
                }
                if r.path == "/refuse" {
                    let _ = tx
                        .send(PluginMessage::Response(ProxyResponse {
                            id: r.id,
                            status: 418,
                            headers: BTreeMap::from([
                                ("content-type".to_owned(), "text/plain".to_owned()),
                                ("set-cookie".to_owned(), "a=b".to_owned()),
                            ]),
                            body: Some(base64::engine::general_purpose::STANDARD.encode("teapot")),
                        }))
                        .await;
                    continue;
                }
                let token = (r.path == "/token")
                    .then(|| std::env::var("FERROSKY_TOKEN").unwrap_or_default());
                let body = serde_json::json!({
                    "token": token,
                    "headers": r.headers,
                    "method": r.method,
                    "path": r.path,
                    "query": r.query,
                    "body": r.body,
                    "version": version,
                    "calls": (r.path == "/state").then_some(&calls),
                    "settings": (r.path == "/state").then_some(&settings),
                    "stream": (r.path == "/stream-state").then(|| stream.json()),
                });
                let mut headers = BTreeMap::new();
                headers.insert("content-type".to_owned(), "application/json".to_owned());
                let _ = tx
                    .send(PluginMessage::Response(ProxyResponse {
                        id: r.id,
                        status: 200,
                        headers,
                        body: Some(
                            base64::engine::general_purpose::STANDARD.encode(body.to_string()),
                        ),
                    }))
                    .await;
            }
            DaemonMessage::RunInstruction(run) => {
                calls.push(serde_json::json!({
                    "kind": run.kind, "settings": run.settings, "context": run.context,
                }));
                let result = |status, message: Option<&str>| {
                    PluginMessage::InstructionResult(InstructionResult {
                        id: run.id,
                        status,
                        message: message.map(str::to_owned),
                        data: serde_json::Value::Null,
                    })
                };
                let progress = PluginMessage::InstructionProgress(InstructionProgress {
                    id: run.id,
                    fraction: Some(0.5),
                    message: Some("half way".into()),
                });
                let answers = match run.kind.as_str() {
                    "go" => vec![progress, result(InstructionStatus::Succeeded, None)],
                    "fail" => vec![result(InstructionStatus::Failed, Some("no luck"))],
                    "die" => std::process::exit(5),
                    "wait" => {
                        waiting.insert(run.id);
                        vec![progress]
                    }
                    _ => vec![progress],
                };
                for answer in answers {
                    let _ = tx.send(answer).await;
                }
            }
            DaemonMessage::CancelInstruction(cancel) => {
                calls.push(serde_json::json!({"kind": "cancel"}));
                if waiting.remove(&cancel.id) {
                    let _ = tx
                        .send(PluginMessage::InstructionResult(InstructionResult {
                            id: cancel.id,
                            status: InstructionStatus::Cancelled,
                            message: None,
                            data: serde_json::Value::Null,
                        }))
                        .await;
                }
            }
            DaemonMessage::EvaluateTrigger(call) => {
                calls.push(serde_json::json!({
                    "kind": call.kind, "settings": call.settings, "context": call.context,
                }));
                if call.kind != "slow" {
                    let _ = tx
                        .send(PluginMessage::TriggerResult(TriggerResult {
                            id: call.id,
                            fire: call.settings["fire"] == true,
                            message: (call.kind == "broken").then(|| "no reading".to_owned()),
                        }))
                        .await;
                }
            }
            DaemonMessage::SettingsChanged(changed) => {
                settings = changed.values;
                if let Some(key) = settings.get_mut("apiKey") {
                    *key = key.as_str().map(str::len).into();
                }
            }
            DaemonMessage::FrameStreamOffer(offer) => {
                stream = StreamState {
                    id: offer.stream,
                    log: vec![format!("offer {}", offer.id)],
                    reader: ferrosky_framering::Reader::open(&offer.region).ok(),
                    ..StreamState::default()
                };
            }
            DaemonMessage::FrameStreamRefused(refused) => {
                stream.log.push(format!("refused {}", refused.reason));
            }
            DaemonMessage::FrameAvailable(_) => stream.read(),
            DaemonMessage::FrameStreamEnded(ended) => {
                stream.read();
                stream
                    .log
                    .push(format!("ended {}", ended.error.unwrap_or_default()));
            }
            DaemonMessage::Shutdown(_) => {
                if mode == "ignore-shutdown" {
                    println!("ignoring shutdown");
                } else {
                    println!("shutting down");
                    std::process::exit(0);
                }
            }
            other => println!("ignored {:?}", std::mem::discriminant(&other)),
        }
    }
}
