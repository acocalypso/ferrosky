// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The SDK against a daemon played by the test.

use crate::{Error, Failure, FrameRequest, Launch, Plugin, Request, Response, wire};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ferrosky_framering::{FrameInfo, Layout, Writer, region_name};
use ferrosky_proto::plugin::{
    CancelInstruction, DaemonMessage, EvaluateTrigger, FEATURE_SAVE_SETTINGS, FrameAvailable,
    FrameStreamEnded, FrameStreamOffer, FrameStreamRefused, InstructionStatus, PluginMessage,
    ProxyRequest, ProxyResponse, Refused, Register, RunInstruction, SettingsChanged, SettingsSaved,
    Shutdown, Welcome,
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::DuplexStream;
use tokio::task::JoinHandle;

fn launch(url: &str) -> Launch {
    Launch {
        id: "demo".to_owned(),
        channel: String::new(),
        data: "data".into(),
        url: url.to_owned(),
        token: "secret".to_owned(),
        certificate: None,
    }
}

struct Daemon {
    stream: DuplexStream,
    plugin: JoinHandle<Result<(), Error>>,
    register: Register,
}

impl Daemon {
    async fn start(plugin: Plugin) -> Self {
        Self::start_at(plugin, "http://127.0.0.1:1").await
    }

    async fn start_at(plugin: Plugin, url: &str) -> Self {
        Self::start_with(plugin, url, vec![FEATURE_SAVE_SETTINGS.to_owned()]).await
    }

    /// `features` is empty for a daemon before 0.2.18.
    async fn start_with(plugin: Plugin, url: &str, features: Vec<String>) -> Self {
        let (stream, other) = tokio::io::duplex(1 << 20);
        let plugin = tokio::spawn(plugin.serve(launch(url), other));
        let mut daemon = Self {
            stream,
            plugin,
            register: Register::default(),
        };
        let PluginMessage::Hello(hello) = daemon.next().await else {
            panic!("no hello")
        };
        assert_eq!(
            (hello.manifest_id.as_str(), hello.version.as_str()),
            ("demo", "1.2.3")
        );
        daemon
            .send(DaemonMessage::Welcome(Welcome {
                protocol: hello.protocol,
                heartbeat_ms: 60_000,
                daemon_version: "0".to_owned(),
                features,
            }))
            .await;
        let PluginMessage::Register(register) = daemon.next().await else {
            panic!("no register")
        };
        daemon.register = register;
        daemon
    }

    async fn send(&mut self, message: DaemonMessage) {
        wire::write(&mut self.stream, &message).await.unwrap();
    }

    /// The next message that is not a sign of life.
    async fn next(&mut self) -> PluginMessage {
        loop {
            let message =
                tokio::time::timeout(Duration::from_secs(10), wire::read(&mut self.stream));
            match message.await.expect("no message").unwrap().expect("closed") {
                PluginMessage::Health(_) => {}
                message => return message,
            }
        }
    }

    async fn run(&mut self, id: u64, kind: &str) {
        self.send(DaemonMessage::RunInstruction(RunInstruction {
            id,
            kind: kind.to_owned(),
            settings: json!({ "stars": 7 }),
            context: Value::Null,
        }))
        .await;
    }

    async fn result(&mut self) -> (u64, InstructionStatus, Option<String>, Value) {
        match self.next().await {
            PluginMessage::InstructionResult(r) => (r.id, r.status, r.message, r.data),
            other => panic!("{other:?}"),
        }
    }

    async fn ask(&mut self, path: &str, body: &str) -> (ProxyResponse, String) {
        self.send(DaemonMessage::Request(ProxyRequest {
            id: 9,
            method: "POST".to_owned(),
            path: path.to_owned(),
            query: None,
            headers: std::collections::BTreeMap::default(),
            body: Some(STANDARD.encode(body)),
        }))
        .await;
        let PluginMessage::Response(answer) = self.next().await else {
            panic!("no response")
        };
        let body = STANDARD.decode(answer.body.clone().unwrap_or_default());
        let body = String::from_utf8(body.unwrap()).unwrap();
        (answer, body)
    }

    async fn end(mut self) {
        self.send(DaemonMessage::Shutdown(Shutdown { grace_ms: 5000 }))
            .await;
        tokio::time::timeout(Duration::from_secs(5), self.plugin)
            .await
            .expect("the plugin does not end")
            .unwrap()
            .unwrap();
    }
}

fn plugin() -> Plugin {
    Plugin::new("1.2.3")
}

#[tokio::test]
async fn steps_succeed_fail_and_stop() {
    let mut daemon = Daemon::start(
        plugin()
            .instruction("count", |call| async move {
                call.progress(Some(0.5), "half");
                Ok(call.settings["stars"].clone())
            })
            .instruction("fail", |_| async { Err(Failure::new("clouds")) })
            .instruction("bug", |_| async { panic!("oops") })
            .instruction("forever", |_| std::future::pending())
            .instruction("tidy", |call| async move {
                let stop = call.cancelled();
                call.progress(None, "waiting");
                stop.cancelled().await;
                call.host.event("tidied", &1);
                Ok(Value::Null)
            }),
    )
    .await;
    assert_eq!(
        daemon.register.instructions,
        ["bug", "count", "fail", "forever", "tidy"]
    );
    daemon.run(1, "count").await;
    let PluginMessage::InstructionProgress(progress) = daemon.next().await else {
        panic!("no progress")
    };
    assert_eq!(
        (progress.id, progress.fraction, progress.message.as_deref()),
        (1, Some(0.5), Some("half"))
    );
    let succeeded = InstructionStatus::Succeeded;
    assert_eq!(daemon.result().await, (1, succeeded, None, json!(7)));

    for (id, kind, text) in [
        (2, "fail", "clouds"),
        (3, "bug", "the plugin has a bug here"),
        (4, "other", "the plugin has no such step"),
    ] {
        daemon.run(id, kind).await;
        let failed = InstructionStatus::Failed;
        let expected = (id, failed, Some(text.to_owned()), Value::Null);
        assert_eq!(daemon.result().await, expected);
    }

    let cancelled = InstructionStatus::Cancelled;
    daemon.run(5, "forever").await;
    let cancel = |id| DaemonMessage::CancelInstruction(CancelInstruction { id });
    daemon.send(cancel(5)).await;
    assert_eq!(daemon.result().await, (5, cancelled, None, Value::Null));

    // This one cleans up before it ends.
    daemon.run(6, "tidy").await;
    assert!(matches!(
        daemon.next().await,
        PluginMessage::InstructionProgress(_)
    ));
    daemon.send(cancel(6)).await;
    assert!(matches!(daemon.next().await, PluginMessage::Event(event) if event.name == "tidied"));
    assert_eq!(daemon.result().await, (6, cancelled, None, Value::Null));
    daemon.end().await;
}

#[tokio::test]
async fn triggers_and_settings() {
    let mut daemon = Daemon::start(
        plugin()
            .settings()
            .on_start(|host| async move { host.event("start", &host.settings()) })
            .trigger("due", |call| async move {
                match call.host.settings()["fire"].as_bool() {
                    Some(fire) => Ok(fire),
                    None => Err(Failure::new("no setting")),
                }
            }),
    )
    .await;
    assert!(daemon.register.settings);
    for (settings, fire, text) in [
        (json!({ "fire": true }), true, None),
        (json!({}), false, Some("no setting".to_owned())),
    ] {
        let first = fire;
        daemon
            .send(DaemonMessage::SettingsChanged(SettingsChanged {
                values: settings,
            }))
            .await;
        if first {
            let PluginMessage::Event(event) = daemon.next().await else {
                panic!("no event")
            };
            assert_eq!(event.data, json!({ "fire": true }));
        }
        daemon
            .send(DaemonMessage::EvaluateTrigger(EvaluateTrigger {
                id: 3,
                kind: "due".to_owned(),
                settings: Value::Null,
                context: Value::Null,
            }))
            .await;
        let PluginMessage::TriggerResult(result) = daemon.next().await else {
            panic!("no result")
        };
        assert_eq!((result.id, result.fire, result.message), (3, fire, text));
    }
    daemon.end().await;
}

#[tokio::test]
async fn routes() {
    let who = |name: &'static str| {
        move |request: Request| async move {
            let body: Value = request.json()?;
            Ok::<_, Failure>(Response::json(&json!([name, request.path, body])))
        }
    };
    let mut daemon = Daemon::start(
        plugin()
            .route("/a", who("short"))
            .route("/a/b", who("long"))
            .route("/big", |_| async {
                Response::new("text/plain", vec![b'x'; 800 * 1024])
            })
            .route("/bug", |_| async { panic!("oops") as Response }),
    )
    .await;
    assert_eq!(daemon.register.routes, ["/a/b", "/big", "/bug", "/a"]);
    let (answer, body) = daemon.ask("/a/b/c", "1").await;
    assert_eq!((answer.id, answer.status), (9, 200));
    assert_eq!(answer.headers["content-type"], "application/json");
    assert_eq!(body, r#"["long","/a/b/c",1]"#);
    assert_eq!(daemon.ask("/a/bc", "1").await.1, r#"["short","/a/bc",1]"#);
    for (path, body, status) in [
        ("/a", "{", 400),
        ("/ab", "1", 404),
        ("/big", "1", 500),
        ("/bug", "1", 500),
    ] {
        let (answer, body) = daemon.ask(path, body).await;
        assert_eq!(answer.status, status, "{path}: {body}");
        assert_eq!(answer.headers["content-type"], "application/problem+json");
    }
    daemon.end().await;
}

#[tokio::test]
async fn a_refused_plugin_says_why() {
    let (mut stream, other) = tokio::io::duplex(1024);
    let run = tokio::spawn(plugin().serve(launch("http://127.0.0.1:1"), other));
    let _: Option<PluginMessage> = wire::read(&mut stream).await.unwrap();
    let refused = DaemonMessage::Refused(Refused {
        reason: "plugin-incompatible".to_owned(),
        message: "too old".to_owned(),
    });
    wire::write(&mut stream, &refused).await.unwrap();
    let error = run.await.unwrap().unwrap_err().to_string();
    assert!(error.contains("plugin-incompatible") && error.contains("too old"));
}

#[tokio::test]
async fn frames_until_the_stream_ends() {
    let mut daemon = Daemon::start(plugin().instruction("watch", |call| async move {
        let request = FrameRequest {
            region: Some((1, 2, 4, 2)),
            ..FrameRequest::new(Duration::from_millis(5))
        };
        let refused = call.host.open_frames(request.clone()).await;
        let refused = refused.unwrap_err();
        assert_eq!(refused.to_string(), "no camera");
        assert_eq!(refused.reason(), Some("device-not-connected"));
        let mut stream = call.host.open_frames(request.clone()).await?;
        call.host.event("open", &1);
        let mut sum = 0;
        while let Some(frame) = stream.next().await {
            sum += frame.info.seq * u64::from(frame.pixels[7]);
        }
        let error = stream.error();
        let reason = stream.reason();
        // Dropped before its end: the camera is given back.
        drop(call.host.open_frames(request).await?);
        Ok(json!([sum, stream.dropped(), error, reason]))
    }))
    .await;
    daemon.run(1, "watch").await;
    let open = |message| match message {
        PluginMessage::OpenFrameStream(open) => open,
        other => panic!("{other:?}"),
    };
    let request = open(daemon.next().await);
    assert!((request.exposure_s - 0.005).abs() < 1e-9);
    assert_eq!(request.roi.map(|roi| (roi.y, roi.width)), Some((2, 4)));
    daemon
        .send(DaemonMessage::FrameStreamRefused(FrameStreamRefused {
            id: request.id,
            reason: "device-not-connected".to_owned(),
            message: "no camera".to_owned(),
        }))
        .await;

    let name = region_name(&format!("sdk-{}", std::process::id()), "demo", "s");
    let mut writer = Writer::create(&name, Layout::new(4, 8).unwrap()).unwrap();
    let offer = |id, stream: &str| {
        DaemonMessage::FrameStreamOffer(FrameStreamOffer {
            id,
            stream: stream.to_owned(),
            region: name.clone(),
            slots: 4,
            slot_size: writer.layout().slot_size() as u64,
        })
    };
    let first = open(daemon.next().await).id;
    let (first, second) = (offer(first, "s1"), |id| offer(id, "s2"));
    daemon.send(first).await;
    assert!(matches!(daemon.next().await, PluginMessage::Event(_)));
    let second = second(3);
    let info = FrameInfo {
        width: 4,
        height: 2,
        ..FrameInfo::default()
    };
    for seq in 1..=3 {
        assert_eq!(writer.write(&info, &[10; 8]).unwrap(), seq);
        let stream = "s1".to_owned();
        daemon
            .send(DaemonMessage::FrameAvailable(FrameAvailable {
                stream,
                seq,
            }))
            .await;
    }
    daemon
        .send(DaemonMessage::FrameStreamEnded(FrameStreamEnded {
            stream: "s1".to_owned(),
            error: Some("cable".to_owned()),
            reason: Some("device-error".to_owned()),
        }))
        .await;
    assert_eq!(open(daemon.next().await).id, 3);
    daemon.send(second).await;
    // The close and the result come from two tasks.
    let mut close = None;
    let mut result = None;
    while close.is_none() || result.is_none() {
        match daemon.next().await {
            PluginMessage::CloseFrameStream(message) => close = Some(message.stream),
            PluginMessage::InstructionResult(message) => result = Some(message.data),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(close.unwrap(), "s2");
    assert_eq!(result.unwrap(), json!([60, 0, "cable", "device-error"]));
    daemon.end().await;
}

#[tokio::test]
async fn closing_a_stream_waits_for_the_free_camera() {
    let mut daemon = Daemon::start(plugin().instruction("record", |call| async move {
        let request = FrameRequest::new(Duration::from_millis(5));
        let mut stream = call.host.open_frames(request).await?;
        call.host.event("open", &1);
        let mut pixels = Vec::new();
        let got = stream.next_into(&mut pixels).await;
        let got = got.map(|info| (info.seq, pixels.len()));
        stream.close().await?;
        call.host.event("closed", &1);
        Ok(json!(got))
    }))
    .await;
    daemon.run(1, "record").await;
    let PluginMessage::OpenFrameStream(open) = daemon.next().await else {
        panic!("no open")
    };
    let name = region_name(&format!("sdk-{}", std::process::id()), "demo", "close");
    let mut writer = Writer::create(&name, Layout::new(4, 8).unwrap()).unwrap();
    daemon
        .send(DaemonMessage::FrameStreamOffer(FrameStreamOffer {
            id: open.id,
            stream: "s".to_owned(),
            region: name.clone(),
            slots: 4,
            slot_size: writer.layout().slot_size() as u64,
        }))
        .await;
    assert!(matches!(daemon.next().await, PluginMessage::Event(e) if e.name == "open"));
    let info = FrameInfo {
        width: 4,
        height: 2,
        ..FrameInfo::default()
    };
    writer.write(&info, &[10; 8]).unwrap();
    daemon
        .send(DaemonMessage::FrameAvailable(FrameAvailable {
            stream: "s".to_owned(),
            seq: 1,
        }))
        .await;
    let PluginMessage::CloseFrameStream(close) = daemon.next().await else {
        panic!("no close")
    };
    assert_eq!(close.stream, "s");
    // The step goes on only when the daemon says that the stream ended.
    daemon
        .send(DaemonMessage::FrameStreamEnded(FrameStreamEnded {
            stream: "s".to_owned(),
            error: None,
            reason: None,
        }))
        .await;
    assert!(matches!(daemon.next().await, PluginMessage::Event(e) if e.name == "closed"));
    let (_, _, error, data) = daemon.result().await;
    assert_eq!((error, data), (None, json!([1, 8])));
    daemon.end().await;
}

#[tokio::test]
async fn settings_are_saved_and_refusals_explained() {
    let save = || {
        plugin().instruction("save", |call| async move {
            match call.host.save_settings(&json!({ "level": 3 })).await {
                Ok(()) => Ok(json!("saved")),
                Err(failure) => Ok(json!([failure.reason(), failure.to_string()])),
            }
        })
    };
    let mut daemon = Daemon::start(save()).await;
    for (reason, message, expected) in [
        (None, None, json!("saved")),
        (
            Some("invalid-request"),
            Some("too high"),
            json!(["invalid-request", "too high"]),
        ),
    ] {
        daemon.run(1, "save").await;
        let PluginMessage::SaveSettings(request) = daemon.next().await else {
            panic!("no save")
        };
        assert_eq!(request.values, json!({ "level": 3 }));
        daemon
            .send(DaemonMessage::SettingsSaved(SettingsSaved {
                id: request.id,
                reason: reason.map(str::to_owned),
                message: message.map(str::to_owned),
            }))
            .await;
        assert_eq!(daemon.result().await.3, expected);
    }
    daemon.end().await;

    // An older daemon would close the channel on the unknown message, so nothing is sent.
    let mut daemon = Daemon::start_with(save(), "http://127.0.0.1:1", Vec::new()).await;
    daemon.run(1, "save").await;
    assert_eq!(daemon.result().await.3[0], "not-supported");
    daemon.end().await;
}

#[test]
fn problems_carry_a_reason() {
    let body = |response: Response| -> Value { serde_json::from_slice(&response.body).unwrap() };
    let with = body(Response::problem_with_reason(409, "demo-busy", "Busy."));
    assert_eq!(with["reason"], "demo-busy");
    assert_eq!(with["detail"], "Busy.");
    assert!(
        body(Response::problem(409, "Busy."))
            .get("reason")
            .is_none()
    );
    let failed = Response::from(Failure::with_reason("demo-x", "No."));
    assert_eq!(
        (failed.status, body(failed)["reason"].clone()),
        (400, json!("demo-x"))
    );
}

#[tokio::test]
async fn the_api_waits_for_jobs_and_explains_refusals() {
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    fn job(state: &str) -> axum::Json<Value> {
        axum::Json(json!({
            "id": "0190b6a0-0000-7000-8000-000000000001", "kind": "camera.capture",
            "state": state, "progress": {}, "resources": [], "parentId": null,
            "createdAt": "2026-01-01T00:00:00Z", "startedAt": null, "finishedAt": null,
            "result": { "imageId": "x" }, "error": null,
        }))
    }
    let app = axum::Router::new()
        .route(
            "/api/v1/imaging/captures",
            post(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer secret");
                (StatusCode::ACCEPTED, job("running"))
            }),
        )
        .route(
            "/api/v1/jobs/{id}",
            get(|headers: HeaderMap| async move {
                assert!(headers["prefer"].to_str().unwrap().starts_with("wait="));
                job("succeeded")
            }),
        )
        .route(
            "/api/v1/mount",
            get(|| async {
                let problem = json!({
                    "type": "about:blank", "title": "Forbidden", "status": 403,
                    "code": "forbidden", "detail": "not granted", "instance": null,
                });
                (StatusCode::FORBIDDEN, axum::Json(problem))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let mut daemon = Daemon::start_at(
        plugin().instruction("take", |call| async move {
            let api = call.host.api();
            let refused = api.get::<Value>("/mount").await.unwrap_err().to_string();
            let job = api
                .run("/imaging/captures", &json!({ "exposureS": 1 }))
                .await?;
            Ok(json!([refused, job.result]))
        }),
        &url,
    )
    .await;
    daemon.run(1, "take").await;
    let (_, _, error, data) = daemon.result().await;
    assert_eq!(error, None);
    assert_eq!(data, json!(["not granted", { "imageId": "x" }]));
    daemon.end().await;
}

#[tokio::test]
async fn https_with_the_certificate_of_the_daemon_only() {
    use axum::extract::ws::{Message, WebSocketUpgrade};
    use axum::routing::get;
    let folder = std::env::temp_dir().join(format!("ferrosky-plugin-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (certificate, key, other) = (
        folder.join("cert.pem"),
        folder.join("key.pem"),
        folder.join("other.pem"),
    );
    // Not made for 127.0.0.1, as is usual.
    let make = || rcgen::generate_simple_self_signed(vec!["observatory.lan".to_owned()]).unwrap();
    let ours = make();
    std::fs::write(&certificate, ours.cert.pem()).unwrap();
    std::fs::write(&key, ours.signing_key.serialize_pem()).unwrap();
    std::fs::write(&other, make().cert.pem()).unwrap();

    let app = axum::Router::new()
        .route("/api/v1/x", get(|| async { "1" }))
        .route(
            "/api/v1/ws",
            get(|socket: WebSocketUpgrade| async move {
                socket
                    .protocols(["ferrosky.v1"])
                    .on_upgrade(|mut socket| async move {
                        let subscribe = socket.recv().await.unwrap().unwrap();
                        let subscribe: Value =
                            serde_json::from_str(subscribe.to_text().unwrap()).unwrap();
                        // The connection breaks after each event; the next one says where to go on.
                        let seq = subscribe["resumeAfter"].as_u64().unwrap_or(0) + 1;
                        let event = json!({
                            "seq": seq, "at": "2026-01-01T00:00:00Z", "topic": "a", "data": seq,
                        });
                        let _ = socket.send(Message::text(event.to_string())).await;
                    })
            }),
        );
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(&certificate, &key);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("https://{}", listener.local_addr().unwrap());
    let server = axum_server::from_tcp_rustls(listener, tls.await.unwrap()).unwrap();
    tokio::spawn(server.serve(app.into_make_service()));

    let api = |file| crate::Api::new(&url, "secret".to_owned(), Some(file)).unwrap();
    assert_eq!(api(&certificate).get::<u32>("/x").await.unwrap(), 1);
    assert!(api(&other).get::<u32>("/x").await.is_err());
    assert!(api(&other).events(&["a"]).await.is_err());
    let mut events = api(&certificate).events(&["a"]).await.unwrap();
    assert_eq!(events.next().await.data, 1);
    assert_eq!(events.next().await.data, 2);
    std::fs::remove_dir_all(folder).unwrap();
}
