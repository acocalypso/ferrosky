// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The curated `core` toolset against a daemon core with the simulator: every tool is called
//! once through an `rmcp` client, and the guards (`sequence-running`, `force`, tokenless
//! `stop_all`) and the picture of `capture_image` are checked.

use base64::Engine as _;
use ferrosky_app::config::DaemonConfig;
use ferrosky_app::paths::Roots;
use ferrosky_app::tokens::TokenStore;
use ferrosky_app::{Core, CoreHandle, CoreOptions, InstanceIdentity, logging};
use ferrosky_mcp::{UNMAPPED_PINS_TOOLS, core_specs};
use ferrosky_proto::Scope;
use rmcp::model::{CallToolRequestParams, CallToolResult, Tool};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ClientHandler, RoleClient, ServiceExt as _};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Default)]
struct Agent;

impl ClientHandler for Agent {}

type Client = RunningService<RoleClient, Agent>;

struct Daemon {
    _dir: tempfile::TempDir,
    core: CoreHandle,
    addr: SocketAddr,
    server: JoinHandle<anyhow::Result<()>>,
}

impl Daemon {
    async fn start(configure: impl FnOnce(&mut DaemonConfig)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut config = DaemonConfig {
            sim: Some(json!({
                "camera": {"width": 320, "height": 240},
                "mount": {"slewRateDegS": 90.0}
            })),
            ..DaemonConfig::default()
        };
        config.security.bind = vec![addr.ip()];
        config.platesolve = Some(ferrosky_app::config::PlateSolveConfig {
            simulator: true,
            ..Default::default()
        });
        configure(&mut config);
        let paths = Roots::under(dir.path()).paths("core-tools-test");
        paths.ensure_dirs().unwrap();
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "core-tools-test".to_owned(),
                id: Uuid::now_v7(),
                port: addr.port(),
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(ferrosky_api::server::serve_with_socket(
            core.clone(),
            listener,
            move |_| {
                ready_tx
                    .send(())
                    .map_err(|()| anyhow::anyhow!("readiness receiver was dropped"))
            },
        ));
        tokio::time::timeout(TIMEOUT, ready_rx)
            .await
            .unwrap()
            .unwrap();
        Self {
            _dir: dir,
            core,
            addr,
            server,
        }
    }

    fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    fn token(&self, name: &str, scope: Scope) -> String {
        self.core.tokens().create(name, scope, None).unwrap()
    }

    async fn client(&self, token: Option<&str>) -> Client {
        let mut config = StreamableHttpClientTransportConfig::with_uri(self.url());
        if let Some(token) = token {
            config = config.auth_header(token);
        }
        Agent
            .serve(StreamableHttpClientTransport::from_config(config))
            .await
            .expect("MCP client initializes")
    }

    async fn stop(self) {
        self.core.request_shutdown();
        let _ = tokio::time::timeout(TIMEOUT, self.server).await;
    }
}

async fn call(client: &Client, name: &str, args: Value) -> CallToolResult {
    let mut params = CallToolRequestParams::new(name.to_owned());
    if let Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    tokio::time::timeout(TIMEOUT, client.call_tool(params))
        .await
        .unwrap_or_else(|_| panic!("{name} finishes"))
        .unwrap_or_else(|e| panic!("{name} is answered: {e}"))
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn names(tools: &[Tool]) -> Vec<String> {
    tools.iter().map(|t| t.name.to_string()).collect()
}

/// What a call may answer. `Problem` still proves the call reached the REST handler: the answer
/// is a problem of the daemon (a status and a reason), not an argument error of the tool.
#[derive(Clone, Copy)]
enum Expect {
    Ok,
    Problem(&'static str),
    /// An error of the daemon, as a problem or as a failed job; not a bad call.
    Refused,
}

fn check(tool: &str, result: &CallToolResult, expect: Expect) {
    let message = text(result);
    match expect {
        Expect::Ok => assert_eq!(result.is_error, Some(false), "{tool}: {message}"),
        Expect::Problem(status) => {
            assert_eq!(result.is_error, Some(true), "{tool}: {message}");
            assert!(message.starts_with(status), "{tool}: {message}");
        }
        Expect::Refused => {
            assert_eq!(result.is_error, Some(true), "{tool}: {message}");
            assert!(!message.contains("invalid arguments"), "{tool}: {message}");
        }
    }
}

/// The job inside a tool result, and its state.
fn job_state(result: &CallToolResult) -> String {
    let body = result.structured_content.clone().unwrap_or(Value::Null);
    let job = body.get("job").unwrap_or(&body);
    job["state"].as_str().unwrap_or_default().to_owned()
}

#[allow(clippy::too_many_lines)] // One table-driven walk over every tool.
#[tokio::test(flavor = "multi_thread")]
async fn every_tool_runs_against_the_simulator() {
    let daemon = Daemon::start(|_| {}).await;
    let token = daemon.token("boss", Scope::Admin);
    let client = daemon.client(Some(&token)).await;

    // The listing carries every curated tool with a valid, closed schema.
    let tools = client.list_all_tools().await.unwrap();
    let listed = names(&tools);
    for spec in core_specs() {
        assert!(
            listed.contains(&spec.name.to_owned()),
            "{} is listed",
            spec.name
        );
    }
    for tool in &tools {
        if core_specs().iter().any(|s| s.name == tool.name.as_ref()) {
            let schema = Value::Object((*tool.input_schema).clone());
            assert_eq!(schema["additionalProperties"], false, "{}", tool.name);
            jsonschema::draft202012::new(&schema).unwrap_or_else(|e| panic!("{}: {e}", tool.name));
        }
    }
    for (name, reason) in UNMAPPED_PINS_TOOLS {
        assert!(!listed.contains(&(*name).to_owned()), "{name}: {reason}");
    }

    let missing = Uuid::now_v7().to_string();
    let channel = Uuid::now_v7().to_string();
    let now = jiff::Timestamp::now().to_string();
    let table: Vec<(&str, Value, Expect)> = vec![
        // Connect the simulator devices first; the later rows need them.
        ("connect_device", json!({"device": "camera"}), Expect::Ok),
        ("connect_device", json!({"device": "mount"}), Expect::Ok),
        ("connect_device", json!({"device": "focuser"}), Expect::Ok),
        (
            "connect_device",
            json!({"device": "filter_wheel"}),
            Expect::Ok,
        ),
        ("connect_device", json!({"device": "rotator"}), Expect::Ok),
        ("connect_device", json!({"device": "dome"}), Expect::Ok),
        (
            "connect_device",
            json!({"device": "flat_device"}),
            Expect::Ok,
        ),
        ("connect_equipment", json!({}), Expect::Ok),
        ("get_status", json!({}), Expect::Ok),
        ("get_system_health", json!({}), Expect::Ok),
        ("get_recent_images", json!({"count": 5}), Expect::Ok),
        ("get_events", json!({"limit": 5}), Expect::Ok),
        (
            "read_log",
            json!({"lines": 5, "min_level": "info"}),
            Expect::Ok,
        ),
        ("get_night", json!({}), Expect::Ok),
        (
            "find_targets",
            json!({"name": "M 31", "limit": 3}),
            Expect::Ok,
        ),
        (
            "get_target_visibility",
            json!({"id": "nothing"}),
            Expect::Problem("404"),
        ),
        ("list_jobs", json!({"state": "running"}), Expect::Ok),
        (
            "get_job",
            json!({"job_id": missing}),
            Expect::Problem("404"),
        ),
        (
            "cancel_job",
            json!({"job_id": missing}),
            Expect::Problem("404"),
        ),
        ("get_planetarium_target", json!({}), Expect::Refused),
        (
            "test_notification_channel",
            json!({"channel_id": channel}),
            Expect::Problem("404"),
        ),
        // Mount.
        ("unpark_mount", json!({}), Expect::Ok),
        ("set_tracking", json!({"enabled": true}), Expect::Ok),
        (
            "slew_mount",
            json!({"ra": "5:35:17", "dec": "80:23:28"}),
            Expect::Ok,
        ),
        // The celestial south pole never rises here.
        (
            "slew_mount",
            json!({"ra": 5.5, "dec": -89.0}),
            Expect::Problem("409"),
        ),
        (
            "center_target",
            json!({"ra": 5.5, "dec": -89.0}),
            Expect::Problem("409"),
        ),
        ("park_mount", json!({}), Expect::Ok),
        ("unpark_mount", json!({}), Expect::Ok),
        ("home_mount", json!({}), Expect::Ok),
        ("set_tracking", json!({"enabled": false}), Expect::Ok),
        // Focus, filters, rotator.
        ("move_focuser", json!({"position": 1000}), Expect::Ok),
        ("change_filter", json!({"position": 0}), Expect::Ok),
        ("move_rotator", json!({"position": 10.0}), Expect::Ok),
        (
            "move_rotator",
            json!({"position": 20.0, "mechanical": true}),
            Expect::Ok,
        ),
        // Flat device and dome.
        (
            "control_flat_device",
            json!({"action": "open_cover"}),
            Expect::Ok,
        ),
        (
            "control_flat_device",
            json!({"action": "light_on"}),
            Expect::Ok,
        ),
        (
            "control_flat_device",
            json!({"action": "light_off"}),
            Expect::Ok,
        ),
        (
            "control_flat_device",
            json!({"action": "close_cover"}),
            Expect::Ok,
        ),
        (
            "control_dome",
            json!({"action": "open_shutter"}),
            Expect::Ok,
        ),
        (
            "control_dome",
            json!({"action": "slew_to_azimuth", "azimuth": 90.0}),
            Expect::Ok,
        ),
        (
            "control_dome",
            json!({"action": "close_shutter"}),
            Expect::Ok,
        ),
        // Camera.
        (
            "cool_camera",
            json!({"target_celsius": -10.0, "duration_minutes": 0.01}),
            Expect::Ok,
        ),
        ("warm_camera", json!({"duration_minutes": 0.01}), Expect::Ok),
        // Plate solving needs a field; the simulator may or may not solve, but the job starts.
        ("plate_solve", json!({"wait_seconds": 20}), Expect::Ok),
        (
            "center_target",
            json!({"ra": 5.5, "dec": 80.0, "tolerance_arcsec": 300.0, "wait_seconds": 30}),
            Expect::Ok,
        ),
        // `connect_equipment` above left the guider out: `start_guiding` connects it.
        ("start_guiding", json!({"wait_seconds": 1}), Expect::Ok),
        ("stop_guiding", json!({}), Expect::Ok),
        ("dither", json!({"wait_seconds": 1}), Expect::Refused),
        ("get_guider_report", json!({}), Expect::Ok),
        ("get_guiding_coach_report", json!({}), Expect::Ok),
        ("list_guide_incidents", json!({}), Expect::Ok),
        (
            "get_guide_incident",
            json!({"id": missing}),
            Expect::Problem("404"),
        ),
        (
            "set_switch",
            json!({"channel_id": "0", "value": 1}),
            Expect::Refused,
        ),
        // Sequence.
        ("get_sequence", json!({}), Expect::Ok),
        ("list_saved_sequences", json!({}), Expect::Ok),
        ("list_target_templates", json!({}), Expect::Ok),
        (
            "add_target",
            json!({"name": "M 42", "ra": 5.588, "dec": -5.39, "exposure_seconds": 1.0, "count": 2}),
            Expect::Ok,
        ),
        (
            "save_sequence",
            json!({"name": "core tools test"}),
            Expect::Ok,
        ),
        ("clear_targets", json!({}), Expect::Ok),
        ("reset_sequence", json!({}), Expect::Ok),
        // No restart interrupted a run here.
        ("get_interrupted_sequence", json!({}), Expect::Ok),
        ("resume_sequence", json!({}), Expect::Problem("404")),
        ("stop_sequence", json!({}), Expect::Ok),
        // Site and time (admin).
        (
            "sync_site",
            json!({"source": "device", "latitude_deg": 48.1, "longitude_deg": 11.5, "accept_far_move": true, "confirm": true}),
            Expect::Ok,
        ),
        (
            "sync_time",
            json!({"source": "client", "utc": now, "mode": "offset", "force": true, "confirm": true}),
            Expect::Ok,
        ),
        // Reads that need data.
        ("get_session_summary", json!({}), Expect::Problem("404")),
        (
            "disconnect_device",
            json!({"device": "flat_device"}),
            Expect::Ok,
        ),
        ("open_observatory", json!({"cool_camera": true}), Expect::Ok),
        (
            "control_dome",
            json!({"action": "stop_following"}),
            Expect::Ok,
        ),
        (
            "control_dome",
            json!({"action": "follow_mount"}),
            Expect::Ok,
        ),
        ("secure_observatory", json!({}), Expect::Ok),
        ("stop_all", json!({}), Expect::Ok),
    ];
    let mut run: Vec<String> = Vec::new();
    for (tool, args, expect) in table {
        let result = call(&client, tool, args).await;
        check(tool, &result, expect);
        if result.is_error == Some(false)
            && !["plate_solve", "center_target"].contains(&tool)
            && let Some(state) = result
                .structured_content
                .as_ref()
                .and_then(|b| b["state"].as_str())
        {
            assert!(
                ["succeeded", "running", "queued"].contains(&state),
                "{tool}: {state}"
            );
        }
        run.push(tool.to_owned());
    }

    // `capture_image` returns the job, the star metrics and a JPEG of at most 1024 px.
    let captured = call(
        &client,
        "capture_image",
        json!({"exposure_seconds": 0.05, "save": true}),
    )
    .await;
    check("capture_image", &captured, Expect::Ok);
    assert_eq!(job_state(&captured), "succeeded", "{}", text(&captured));
    let body = captured.structured_content.clone().unwrap();
    let image_id = body["image"]["id"].as_str().expect("image id").to_owned();
    assert_eq!(body["image"]["widthPx"], 320);
    assert!(body["image"].get("hfrPx").is_some());
    let image = captured
        .content
        .iter()
        .find_map(|c| c.as_image())
        .expect("a JPEG is returned");
    assert_eq!(image.mime_type, "image/jpeg");
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(&image.data)
        .unwrap();
    let (width, height) = jpeg_size(&jpeg);
    assert!(
        width <= 1024 && height <= 1024 && width > 0,
        "{width}x{height}"
    );
    run.push("capture_image".to_owned());

    // `get_image` returns the newest image, or one by id, at the requested width.
    let newest = call(&client, "get_image", json!({})).await;
    check("get_image", &newest, Expect::Ok);
    assert!(newest.content.iter().any(|c| c.as_image().is_some()));
    let small = call(&client, "get_image", json!({"id": image_id, "width": 128})).await;
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(
            &small
                .content
                .iter()
                .find_map(|c| c.as_image())
                .unwrap()
                .data,
        )
        .unwrap();
    assert_eq!(jpeg_size(&jpeg).0, 128);
    run.push("get_image".to_owned());

    // `load_sequence` takes the id of a saved sequence.
    let saved = call(&client, "list_saved_sequences", json!({})).await;
    let listed_text = text(&saved);
    let entries: serde_json::Value = serde_json::from_str(&listed_text)
        .unwrap_or_else(|error| panic!("a JSON list: {error}: {listed_text}"));
    let id = entries
        .as_array()
        .and_then(|list| list.iter().find(|e| e["name"] == "core tools test"))
        .and_then(|entry| entry["id"].as_str())
        .unwrap_or_else(|| panic!("the saved sequence: {listed_text}"))
        .to_owned();
    check(
        "load_sequence",
        &call(&client, "load_sequence", json!({"id": id})).await,
        Expect::Ok,
    );
    run.push("load_sequence".to_owned());
    // The sequence is empty, so starting it finishes at once or is refused by its checks; the
    // tool still returns a job or a problem of the daemon.
    let started = call(&client, "start_sequence", json!({"skip_validation": true})).await;
    assert!(
        !text(&started).contains("invalid arguments"),
        "{}",
        text(&started)
    );
    run.push("start_sequence".to_owned());

    // Autofocus and the other long jobs return their job after `wait_seconds`.
    let af = call(&client, "run_autofocus", json!({"wait_seconds": 0})).await;
    assert!(!text(&af).contains("invalid arguments"), "{}", text(&af));
    run.push("run_autofocus".to_owned());
    call(&client, "stop_all", json!({})).await;

    // Every tool of the set was exercised.
    for spec in core_specs() {
        assert!(
            run.iter().any(|n| n == spec.name),
            "{} has no test",
            spec.name
        );
    }
    client.cancel().await.ok();
    daemon.stop().await;
}

/// Width and height from the start-of-frame marker of a JPEG.
fn jpeg_size(bytes: &[u8]) -> (u32, u32) {
    assert_eq!(&bytes[..2], [0xFF, 0xD8], "not a JPEG");
    let mut i = 2;
    while i + 9 < bytes.len() {
        assert_eq!(bytes[i], 0xFF, "marker at {i}");
        let marker = bytes[i + 1];
        let length = usize::from(u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]));
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            let height = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
            let width = u32::from(u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]));
            return (width, height);
        }
        i += 2 + length;
    }
    panic!("no frame header");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hardware_tool_is_refused_while_a_sequence_runs() {
    let daemon = Daemon::start(|_| {}).await;
    let admin = daemon.token("boss", Scope::Admin);
    let control = daemon.token("operator", Scope::Control);
    let boss = daemon.client(Some(&admin)).await;
    let operator = daemon.client(Some(&control)).await;
    for device in ["camera", "mount"] {
        check(
            "connect_device",
            &call(&boss, "connect_device", json!({"device": device})).await,
            Expect::Ok,
        );
    }
    check(
        "unpark_mount",
        &call(&boss, "unpark_mount", json!({})).await,
        Expect::Ok,
    );

    // A sequence that waits for a minute.
    let mut wait = ferrosky_sequencer::Node::new("utility.wait");
    wait.params.insert("durationS".into(), json!(60.0));
    let mut root = ferrosky_sequencer::Node::new("container.sequential");
    root.items = vec![wait];
    let document = json!(ferrosky_sequencer::SequenceDoc::new(root));
    let loaded = call(
        &boss,
        "call_operation",
        json!({"operationId": "loadSequence", "arguments": {"body": document}}),
    )
    .await;
    check("loadSequence", &loaded, Expect::Ok);
    let started = call(&boss, "start_sequence", json!({"wait_seconds": 0})).await;
    check("start_sequence", &started, Expect::Ok);
    let sequence_job = started.structured_content.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_until_running(&boss).await;

    // The guard names the reason; `force` needs admin.
    let refused = call(&operator, "slew_mount", json!({"ra": 5.5, "dec": 80.0})).await;
    assert_eq!(refused.is_error, Some(true));
    assert!(
        text(&refused).contains("sequence-running"),
        "{}",
        text(&refused)
    );
    let forbidden = call(
        &operator,
        "slew_mount",
        json!({"ra": 5.5, "dec": 80.0, "force": true}),
    )
    .await;
    assert!(
        text(&forbidden).contains("auth-scope-required"),
        "{}",
        text(&forbidden)
    );
    let forced = call(
        &boss,
        "slew_mount",
        json!({"ra": 5.5, "dec": 80.0, "force": true, "wait_seconds": 0, "confirm": true}),
    )
    .await;
    assert!(
        !text(&forced).contains("sequence-running"),
        "{}",
        text(&forced)
    );

    // The stop tools are not guarded: `stop_all` ends the sequence.
    let stopped = call(&operator, "stop_all", json!({})).await;
    check("stop_all", &stopped, Expect::Ok);
    assert_eq!(job_state(&stopped), "succeeded", "{}", text(&stopped));
    let job = call(&operator, "get_job", json!({"job_id": sequence_job})).await;
    assert_eq!(job.structured_content.unwrap()["state"], "cancelled");
    let after = call(&operator, "slew_mount", json!({"ra": 5.5, "dec": 80.0})).await;
    assert!(
        !text(&after).contains("sequence-running"),
        "{}",
        text(&after)
    );

    boss.cancel().await.ok();
    operator.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn callers_without_a_token_cannot_use_stop_all() {
    // The default tokenless scope is `read`: the tool is neither listed nor callable.
    let daemon = Daemon::start(|_| {}).await;
    let reader = daemon.client(None).await;
    let listed = names(&reader.list_all_tools().await.unwrap());
    assert!(!listed.contains(&"stop_all".to_owned()));
    let refused = call(&reader, "stop_all", json!({})).await;
    assert_eq!(refused.is_error, Some(true));
    assert!(
        text(&refused).contains("auth-scope-required"),
        "{}",
        text(&refused)
    );
    reader.cancel().await.ok();
    daemon.stop().await;

    // With `tokenlessScope = "control"` the tool is listed for tokenless callers of other
    // tools, but `stop_all` still needs a token.
    let daemon = Daemon::start(|c| c.mcp.tokenless_scope = Scope::Control).await;
    let tokenless = daemon.client(None).await;
    let refused = call(&tokenless, "stop_all", json!({})).await;
    assert_eq!(refused.is_error, Some(true));
    assert!(
        text(&refused).contains("mcp-token-required"),
        "{}",
        text(&refused)
    );
    let allowed = call(&tokenless, "secure_observatory", json!({})).await;
    check("secure_observatory", &allowed, Expect::Ok);
    tokenless.cancel().await.ok();

    let token = daemon.token("operator", Scope::Control);
    let operator = daemon.client(Some(&token)).await;
    check(
        "stop_all",
        &call(&operator, "stop_all", json!({})).await,
        Expect::Ok,
    );
    operator.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_arguments_are_reported_before_anything_runs() {
    let daemon = Daemon::start(|_| {}).await;
    let token = daemon.token("boss", Scope::Admin);
    let client = daemon.client(Some(&token)).await;
    for (tool, args, needle) in [
        ("slew_mount", json!({"ra": 5.5}), "`dec` is required"),
        ("slew_mount", json!({"ra": 30.0, "dec": 0}), "[0, 24) hours"),
        (
            "capture_image",
            json!({"exposure_seconds": 99999}),
            "between",
        ),
        ("control_dome", json!({"action": "explode"}), "one of"),
        ("get_status", json!({"nope": 1}), "unknown argument"),
        (
            "cool_camera",
            json!({"target_celsius": "cold"}),
            "must be a number",
        ),
    ] {
        let result = call(&client, tool, args).await;
        assert_eq!(result.is_error, Some(true), "{tool}");
        let message = text(&result);
        assert!(message.contains("invalid arguments"), "{tool}: {message}");
        assert!(message.contains(needle), "{tool}: {message}");
    }
    client.cancel().await.ok();
    daemon.stop().await;
}

/// Wait until the sequencer reports `running`. The start job returns first, and a slow host
/// shows the gap.
async fn wait_until_running(boss: &Client) {
    let started_at = std::time::Instant::now();
    loop {
        let state = call(
            boss,
            "call_operation",
            json!({"operationId": "getSequencerState", "arguments": {}}),
        )
        .await;
        let status = state
            .structured_content
            .as_ref()
            .and_then(|body| body.pointer("/body/status").or_else(|| body.get("status")))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if status.as_deref() == Some("running") {
            break;
        }
        assert!(
            started_at.elapsed() < std::time::Duration::from_secs(20),
            "the sequence did not start: {status:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}
