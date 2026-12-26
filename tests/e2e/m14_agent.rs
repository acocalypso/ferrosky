// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! An agent plans, slews, centers, captures, reads and secures the observatory through MCP
//! against a real `ferroskyd --sim`, once over Streamable HTTP and once over the `ferrosky mcp`
//! stdio command.

use base64::Engine as _;
use ferrosky_proto::Scope;
use ferrosky_testkit::daemon::{self, Daemon, SpawnOptions};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ReadResourceRequestParams, ResourceContents,
};
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{RoleClient, ServiceExt as _};
use serde_json::{Value, json};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(90);

type Client = RunningService<RoleClient, ()>;

async fn start(temp: &std::path::Path, instance: &str) -> Daemon {
    let claims = json!(temp.join("claims"));
    daemon::spawn(
        daemon::binary().await.unwrap(),
        temp,
        instance,
        SpawnOptions {
            port: Some(0),
            seed_tokens: vec![("agent".to_owned(), Scope::Control)],
            deployment: Some(format!(
                "[alpaca]\ndiscover=false\n[ascom]\nenabled=false\n[paths]\nclaim_runtime_dir={claims}\n[platesolve]\nsimulator=true\n"
            )),
            ..SpawnOptions::default()
        },
    )
    .await
    .unwrap()
}

fn agent_token(daemon: &Daemon) -> String {
    daemon
        .seeded_tokens
        .iter()
        .find(|(name, _)| name == "agent")
        .map(|(_, token)| token.clone())
        .expect("seeded agent token")
}

async fn call(client: &Client, name: &str, args: Value) -> CallToolResult {
    let mut params = CallToolRequestParams::new(name.to_owned());
    if let Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    let result = tokio::time::timeout(WAIT, client.call_tool(params))
        .await
        .unwrap_or_else(|_| panic!("{name} finishes"))
        .unwrap_or_else(|e| panic!("{name} is answered: {e}"));
    assert_ne!(result.is_error, Some(true), "{name}: {result:?}");
    result
}

fn body(result: &CallToolResult) -> Value {
    result.structured_content.clone().unwrap_or_else(|| {
        let text: String = result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect();
        serde_json::from_str(&text).unwrap_or(Value::Null)
    })
}

/// The whole night: plan, slew, center, capture, read, secure.
async fn night(client: &Client) {
    let tools = client.list_all_tools().await.unwrap();
    assert!(tools.iter().any(|t| t.name == "secure_observatory"));

    // Plan.
    call(client, "get_night", json!({})).await;
    call(client, "find_targets", json!({"name": "M 31", "limit": 3})).await;

    // Slew and center.
    for device in ["camera", "mount"] {
        call(client, "connect_device", json!({"device": device})).await;
    }
    call(client, "unpark_mount", json!({})).await;
    call(client, "slew_mount", json!({"ra": 5.5, "dec": 60.0})).await;
    let centered = call(
        client,
        "center_target",
        json!({"ra": 5.5, "dec": 80.0, "tolerance_arcsec": 300.0, "wait_seconds": 30}),
    )
    .await;
    assert_eq!(body(&centered)["state"], "succeeded", "{centered:?}");

    // Capture, then read the frame and the state back as resources.
    let captured = call(
        client,
        "capture_image",
        json!({"exposure_seconds": 0.1, "wait_seconds": 30}),
    )
    .await;
    let id = body(&captured)["image"]["id"]
        .as_str()
        .expect("image id")
        .to_owned();
    let image = client
        .read_resource(ReadResourceRequestParams::new(format!(
            "ferrosky://images/{id}"
        )))
        .await
        .unwrap();
    let ResourceContents::BlobResourceContents {
        blob, mime_type, ..
    } = &image.contents[0]
    else {
        panic!("the image is a blob");
    };
    assert_eq!(mime_type.as_deref(), Some("image/jpeg"));
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(blob)
        .unwrap();
    assert_eq!(&jpeg[..2], [0xFF, 0xD8]);
    let status = client
        .read_resource(ReadResourceRequestParams::new("ferrosky://status"))
        .await
        .unwrap();
    assert!(matches!(
        status.contents[0],
        ResourceContents::TextResourceContents { .. }
    ));

    // Secure the observatory; the mount ends parked.
    call(client, "secure_observatory", json!({})).await;
}

async fn over_http(daemon: &Daemon) {
    let config = StreamableHttpClientTransportConfig::with_uri(format!("{}mcp", daemon.base_url()))
        .auth_header(agent_token(daemon));
    let client: Client =
        ().serve(StreamableHttpClientTransport::from_config(config))
            .await
            .expect("HTTP client initializes");
    night(&client).await;
    let _ = client.cancel().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_runs_a_night_over_http() {
    let temp = tempfile::tempdir().unwrap();
    let daemon = start(temp.path(), "m14agent").await;
    over_http(&daemon).await;
    daemon.shutdown().await.unwrap();
}

/// The `ferrosky` executable next to the daemon (`FERROSKY_BIN` overrides it).
async fn cli() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("FERROSKY_BIN") {
        return path.into();
    }
    let daemon = daemon::binary().await.unwrap();
    let name = if cfg!(windows) {
        "ferrosky.exe"
    } else {
        "ferrosky"
    };
    let path = daemon.with_file_name(name);
    if !path.is_file() {
        // `cargo test` builds no binary of a package without integration tests, so build the
        // CLI next to the daemon the way the testkit builds the daemon.
        let status = ferrosky_testkit::daemon::cargo()
            .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .args(["build", "-p", "ferrosky", "--locked"])
            .status()
            .await
            .unwrap();
        assert!(status.success(), "building the ferrosky CLI failed");
    }
    path
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_runs_a_night_over_the_stdio_command() {
    let temp = tempfile::tempdir().unwrap();
    let daemon = start(temp.path(), "m14stdio").await;
    let mut command = tokio::process::Command::new(cli().await);
    command
        .args(["mcp", "--url", daemon.base_url().as_str()])
        .env("FERROSKY_TOKEN", agent_token(&daemon));
    let (transport, stderr) = TokioChildProcess::builder(command)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("ferrosky mcp starts");
    let client: Client = ().serve(transport).await.expect("stdio client initializes");
    // Logs go to stderr only; stdout carried nothing but the protocol (the handshake worked).
    drop(stderr);
    night(&client).await;
    let _ = client.cancel().await;
    daemon.shutdown().await.unwrap();
}

/// Collects `resources/updated` notifications.
#[derive(Clone)]
struct Listener(tokio::sync::mpsc::UnboundedSender<String>);

impl rmcp::ClientHandler for Listener {
    async fn on_resource_updated(
        &self,
        params: rmcp::model::ResourceUpdatedNotificationParam,
        _context: rmcp::service::NotificationContext<RoleClient>,
    ) {
        let _ = self.0.send(params.uri);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_stdio_command_forwards_resource_updates() {
    let temp = tempfile::tempdir().unwrap();
    let daemon = start(temp.path(), "m14notify").await;
    let mut command = tokio::process::Command::new(cli().await);
    command
        .args(["mcp", "--url", daemon.base_url().as_str()])
        .env("FERROSKY_TOKEN", agent_token(&daemon));
    let (transport, _stderr) = TokioChildProcess::builder(command)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("ferrosky mcp starts");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let client = Listener(tx).serve(transport).await.expect("initializes");
    #[expect(deprecated, reason = "resources/subscribe is the legacy-protocol call")]
    client
        .subscribe(rmcp::model::SubscribeRequestParams::new(
            "ferrosky://images/latest",
        ))
        .await
        .unwrap();
    for device in ["camera", "mount"] {
        call_plain(&client, "connect_device", json!({"device": device})).await;
    }
    call_plain(
        &client,
        "capture_image",
        json!({"exposure_seconds": 0.1, "wait_seconds": 30}),
    )
    .await;
    let uri = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("an update arrives within 5 s")
        .expect("channel open");
    assert_eq!(uri, "ferrosky://images/latest");
    let _ = client.cancel().await;
    daemon.shutdown().await.unwrap();
}

async fn call_plain<H: rmcp::ClientHandler>(
    client: &RunningService<RoleClient, H>,
    name: &str,
    args: Value,
) {
    let mut params = CallToolRequestParams::new(name.to_owned());
    if let Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    let result = tokio::time::timeout(WAIT, client.call_tool(params))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(result.is_error, Some(true), "{name}: {result:?}");
}
