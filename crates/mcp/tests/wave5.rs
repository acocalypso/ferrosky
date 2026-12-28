// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! MCP wave 5 against a daemon core with the simulator, over Streamable HTTP with an `rmcp`
//! client: resources, notifications, progress, prompts, confirmation and the `sequencer` toolset,
//! each on protocol 2025-11-25 and 2026-07-28 where they differ.

#![expect(
    deprecated,
    reason = "logging and resources/subscribe are legacy-only in 2026-07-28 but the server still serves them"
)]

use base64::Engine as _;
use ferrosky_app::config::DaemonConfig;
use ferrosky_app::paths::Roots;
use ferrosky_app::tokens::TokenStore;
use ferrosky_app::{Core, CoreHandle, CoreOptions, InstanceIdentity, logging};
use ferrosky_proto::Scope;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ElicitRequestParams,
    ElicitResult, ElicitationAction, ErrorCode, Implementation, LoggingLevel,
    LoggingMessageNotificationParam, ProgressNotificationParam, ProgressToken, ProtocolVersion,
    ReadResourceRequestParams, ResourceContents, ResourceUpdatedNotificationParam,
    SetLevelRequestParams, SubscribeRequestParams, SubscriptionFilter,
};
use rmcp::service::{NotificationContext, RequestContext, RunningService, ServiceError};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{
    ClientHandler, ClientLifecycleMode, ClientServiceExt as _, RoleClient, ServiceExt as _,
};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(60);

/// What the test client saw.
#[derive(Default)]
struct Seen {
    updated: Vec<String>,
    progress: Vec<ProgressNotificationParam>,
    logs: Vec<LoggingMessageNotificationParam>,
    tools_changed: usize,
    elicitations: Vec<String>,
}

/// An agent client. `elicit` is how it answers a confirmation; `None`: it cannot ask its user.
#[derive(Clone)]
struct Agent {
    elicit: Option<ElicitationAction>,
    seen: Arc<Mutex<Seen>>,
    updates: mpsc::UnboundedSender<String>,
}

impl Agent {
    fn new(elicit: Option<ElicitationAction>) -> (Self, mpsc::UnboundedReceiver<String>) {
        let (updates, rx) = mpsc::unbounded_channel();
        (
            Self {
                elicit,
                seen: Arc::default(),
                updates,
            },
            rx,
        )
    }
}

impl ClientHandler for Agent {
    fn get_info(&self) -> ClientConfig {
        let caps = if self.elicit.is_some() {
            ClientCapabilities::builder().enable_elicitation().build()
        } else {
            ClientCapabilities::default()
        };
        ClientConfig::new(caps, Implementation::new("wave5-test", "1"))
    }

    #[expect(clippy::unused_async_trait_impl, reason = "keeps the trait signature")]
    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, rmcp::ErrorData> {
        if let ElicitRequestParams::FormElicitationParams { message, .. } = &request {
            self.seen.lock().unwrap().elicitations.push(message.clone());
        }
        let action = self.elicit.clone().unwrap_or(ElicitationAction::Decline);
        let accept = action == ElicitationAction::Accept;
        let mut result = ElicitResult::new(action);
        if accept {
            result = result.with_content(json!({"confirm": true}));
        }
        Ok(result)
    }

    async fn on_resource_updated(
        &self,
        params: ResourceUpdatedNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        self.seen.lock().unwrap().updated.push(params.uri.clone());
        let _ = self.updates.send(params.uri);
    }

    async fn on_progress(
        &self,
        params: ProgressNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        self.seen.lock().unwrap().progress.push(params);
    }

    async fn on_logging_message(
        &self,
        params: LoggingMessageNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        self.seen.lock().unwrap().logs.push(params);
    }

    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.seen.lock().unwrap().tools_changed += 1;
    }
}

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
        let paths = Roots::under(dir.path()).paths("wave5-test");
        paths.ensure_dirs().unwrap();
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "wave5-test".to_owned(),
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

    fn token(&self, name: &str, scope: Scope) -> String {
        self.core.tokens().create(name, scope, None).unwrap()
    }

    /// Connect as `agent`. `stateless` selects protocol 2026-07-28.
    async fn client(&self, agent: Agent, token: Option<&str>, stateless: bool) -> Client {
        let mut config =
            StreamableHttpClientTransportConfig::with_uri(format!("http://{}/mcp", self.addr));
        if let Some(token) = token {
            config = config.auth_header(token);
        }
        let transport = StreamableHttpClientTransport::from_config(config);
        let service = if stateless {
            agent
                .serve_with_lifecycle(
                    transport,
                    ClientLifecycleMode::Discover {
                        preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                    },
                )
                .await
        } else {
            agent.serve(transport).await
        };
        service.expect("MCP client initializes")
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
        .expect("tool call finishes")
        .expect("tool call is answered")
}

async fn call_operation(client: &Client, id: &str, arguments: Value) -> CallToolResult {
    call(
        client,
        "call_operation",
        json!({"operationId": id, "arguments": arguments}),
    )
    .await
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn json_of(result: &CallToolResult) -> Value {
    result
        .structured_content
        .clone()
        .unwrap_or_else(|| serde_json::from_str(&text(result)).unwrap_or(Value::Null))
}

async fn connect_sim(client: &Client) {
    for device in ["camera", "mount"] {
        let r = call(client, "connect_device", json!({"device": device})).await;
        assert_ne!(r.is_error, Some(true), "{device}: {}", text(&r));
    }
}

/// A snapshot capture; returns the image id and the job id.
async fn capture(client: &Client) -> (String, String) {
    let r = call(
        client,
        "capture_image",
        json!({"exposure_seconds": 0.1, "wait_seconds": 30}),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let v = json_of(&r);
    (
        v["image"]["id"].as_str().expect("image id").to_owned(),
        v["job"]["id"].as_str().expect("job id").to_owned(),
    )
}

#[tokio::test(flavor = "multi_thread")]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario, run on both protocol versions"
)]
async fn resources_list_read_and_template_on_both_protocol_versions() {
    let daemon = Daemon::start(|_| {}).await;
    let token = daemon.token("agent", Scope::Control);
    for stateless in [false, true] {
        let (agent, _rx) = Agent::new(None);
        let client = daemon.client(agent, Some(&token), stateless).await;
        let resources = client.list_all_resources().await.unwrap();
        let uris: Vec<&str> = resources.iter().map(|r| r.uri.as_str()).collect();
        for uri in [
            "ferrosky://status",
            "ferrosky://sequence/current",
            "ferrosky://logs/recent",
            "ferrosky://images/latest",
            "ferrosky://session/report",
            "ferrosky://site",
            "ferrosky://night",
        ] {
            assert!(uris.contains(&uri), "{uri} in {uris:?}");
        }
        let templates = client.list_all_resource_templates().await.unwrap();
        let mut found: Vec<&str> = templates.iter().map(|t| t.uri_template.as_str()).collect();
        found.sort_unstable();
        assert_eq!(
            found,
            [
                "ferrosky://images/{id}",
                "ferrosky://jobs/{id}",
                "ferrosky://notifications/reports/{id}"
            ]
        );

        connect_sim(&client).await;
        let status = client
            .read_resource(ReadResourceRequestParams::new("ferrosky://status"))
            .await
            .unwrap();
        let ResourceContents::TextResourceContents {
            text, mime_type, ..
        } = &status.contents[0]
        else {
            panic!("status is text");
        };
        assert_eq!(mime_type.as_deref(), Some("application/json"));
        let doc: Value = serde_json::from_str(text).unwrap();
        assert!(doc.get("devices").is_some(), "{doc}");

        // The newest image is a JPEG, and so is one by id; a job reads as JSON.
        let (image, job) = capture(&client).await;
        for uri in [
            "ferrosky://images/latest".to_owned(),
            format!("ferrosky://images/{image}"),
        ] {
            let read = client
                .read_resource(ReadResourceRequestParams::new(uri.clone()))
                .await
                .unwrap();
            let ResourceContents::BlobResourceContents {
                blob, mime_type, ..
            } = &read.contents[0]
            else {
                panic!("{uri} is a blob");
            };
            assert_eq!(mime_type.as_deref(), Some("image/jpeg"), "{uri}");
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(blob)
                .unwrap();
            assert_eq!(&bytes[..2], &[0xFF, 0xD8], "{uri} starts as a JPEG");
        }
        let read = client
            .read_resource(ReadResourceRequestParams::new(format!(
                "ferrosky://jobs/{job}"
            )))
            .await
            .unwrap();
        let ResourceContents::TextResourceContents { text, .. } = &read.contents[0] else {
            panic!("job is text");
        };
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap()["id"],
            job.as_str()
        );

        for uri in [
            "ferrosky://site",
            "ferrosky://night",
            "ferrosky://sequence/current",
            "ferrosky://logs/recent",
        ] {
            let read = client
                .read_resource(ReadResourceRequestParams::new(uri))
                .await
                .unwrap_or_else(|e| panic!("{uri}: {e}"));
            assert!(!read.contents.is_empty(), "{uri}");
            // Nobody entered a site in this daemon, so the example must not pass for one.
            let flag = match uri {
                "ferrosky://site" => "configured",
                "ferrosky://night" => "siteConfigured",
                _ => continue,
            };
            let ResourceContents::TextResourceContents { text, .. } = &read.contents[0] else {
                panic!("{uri} is text");
            };
            let value: Value = serde_json::from_str(text).unwrap();
            assert_eq!(value[flag], false, "{uri}: {value}");
        }

        // A missing report, image or URI is a resource error, not an empty answer.
        for uri in [
            "ferrosky://notifications/reports/00000000-0000-0000-0000-000000000001",
            "ferrosky://images/00000000-0000-0000-0000-000000000001",
            "ferrosky://jobs/00000000-0000-0000-0000-000000000001",
            "ferrosky://nothing",
        ] {
            let error = client
                .read_resource(ReadResourceRequestParams::new(uri))
                .await
                .expect_err(uri);
            let ServiceError::McpError(data) = error else {
                panic!("{uri}: {error:?}");
            };
            assert!(
                data.code == ErrorCode::RESOURCE_NOT_FOUND
                    || data.code == ErrorCode::INVALID_PARAMS,
                "{uri}: {data:?}"
            );
        }
        client.cancel().await.ok();
    }
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_capture_updates_the_subscribed_image_resource_within_two_seconds() {
    let daemon = Daemon::start(|_| {}).await;
    let token = daemon.token("agent", Scope::Control);

    // Protocol 2025-11-25: resources/subscribe.
    let (agent, mut updates) = Agent::new(None);
    let client = daemon.client(agent, Some(&token), false).await;
    connect_sim(&client).await;
    client
        .subscribe(SubscribeRequestParams::new("ferrosky://images/latest"))
        .await
        .unwrap();
    let started = std::time::Instant::now();
    capture(&client).await;
    let uri = tokio::time::timeout(Duration::from_secs(2), updates.recv())
        .await
        .expect("an update within 2 s of the capture")
        .unwrap();
    assert_eq!(uri, "ferrosky://images/latest");
    assert!(started.elapsed() < Duration::from_secs(5));
    client.cancel().await.ok();

    // Protocol 2026-07-28: subscriptions/listen.
    let (agent, _rx) = Agent::new(None);
    let client = daemon.client(agent, Some(&token), true).await;
    let filter = SubscriptionFilter::builder()
        .resource_subscriptions(vec!["ferrosky://images/latest".to_owned()])
        .build();
    let mut subscription = client.listen(filter).await.unwrap();
    capture(&client).await;
    let note = tokio::time::timeout(Duration::from_secs(3), subscription.next())
        .await
        .expect("a listen update")
        .unwrap()
        .expect("a notification");
    assert!(
        format!("{note:?}").contains("ferrosky://images/latest"),
        "{note:?}"
    );
    drop(subscription);
    client.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn coalescing_sends_one_update_per_second_for_a_burst() {
    let daemon = Daemon::start(|_| {}).await;
    let token = daemon.token("agent", Scope::Control);
    let (agent, _rx) = Agent::new(None);
    let seen = agent.seen.clone();
    let client = daemon.client(agent, Some(&token), false).await;
    connect_sim(&client).await;
    client
        .subscribe(SubscribeRequestParams::new("ferrosky://status"))
        .await
        .unwrap();
    // Many state changes inside a few seconds.
    let started = std::time::Instant::now();
    for _ in 0..6 {
        capture(&client).await;
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let seconds = started.elapsed().as_secs_f64();
    let count = seen.lock().unwrap().updated.len();
    assert!(count >= 1, "status was announced");
    assert!(
        f64::from(u32::try_from(count).unwrap()) <= seconds.ceil() + 1.0,
        "{count} updates in {seconds:.1} s is at most 1 Hz"
    );
    client.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slew_reports_progress_and_a_cancelled_job_logs_a_warning() {
    let daemon = Daemon::start(|_| {}).await;
    let token = daemon.token("agent", Scope::Control);
    let (agent, _rx) = Agent::new(None);
    let seen = agent.seen.clone();
    let client = daemon.client(agent, Some(&token), false).await;
    connect_sim(&client).await;
    let unpark = call(&client, "unpark_mount", json!({})).await;
    assert_ne!(unpark.is_error, Some(true), "{}", text(&unpark));
    client
        .set_level(SetLevelRequestParams::new(LoggingLevel::Info))
        .await
        .unwrap();

    let mut params = CallToolRequestParams::new("slew_mount").with_arguments(
        json!({"ra": 5.5, "dec": 60.0, "wait_seconds": 30})
            .as_object()
            .unwrap()
            .clone(),
    );
    let mut meta = rmcp::model::RequestMetaObject::default();
    meta.set_progress_token(ProgressToken(rmcp::model::NumberOrString::String(
        "slew-1".into(),
    )));
    params.meta = Some(meta);
    let result = tokio::time::timeout(TIMEOUT, client.call_tool(params))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(result.is_error, Some(true), "{}", text(&result));
    tokio::time::sleep(Duration::from_millis(300)).await;
    {
        let seen = seen.lock().unwrap();
        assert!(!seen.progress.is_empty(), "the slew reported progress");
        assert!(
            seen.progress
                .windows(2)
                .all(|w| w[1].progress > w[0].progress)
        );
    }

    // A long exposure that is cancelled ends `cancelled`: a warning notification.
    let started = call(
        &client,
        "capture_image",
        json!({"exposure_seconds": 20, "wait_seconds": 0}),
    )
    .await;
    let job = json_of(&started)["job"]["id"]
        .as_str()
        .expect("job")
        .to_owned();
    let cancelled = call(&client, "cancel_job", json!({"job_id": job})).await;
    assert_ne!(cancelled.is_error, Some(true), "{}", text(&cancelled));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let found = seen.lock().unwrap().logs.iter().any(|l| {
                l.level == LoggingLevel::Warning && l.logger.as_deref() == Some("job.finished")
            });
            if found {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("a warning log for the cancelled job");
    client.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn prompts_list_and_get() {
    let daemon = Daemon::start(|_| {}).await;
    let (agent, _rx) = Agent::new(None);
    let client = daemon.client(agent, None, false).await;
    let prompts = client.list_all_prompts().await.unwrap();
    let mut names: Vec<&str> = prompts.iter().map(|p| p.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "diagnose_guiding",
            "end_of_night",
            "plan_tonight",
            "start_session",
            "troubleshoot_focus"
        ]
    );
    let got = client
        .get_prompt(rmcp::model::GetPromptRequestParams::new("plan_tonight"))
        .await
        .unwrap();
    assert_ne!(got.messages.len(), 0);
    assert!(
        client
            .get_prompt(rmcp::model::GetPromptRequestParams::new("nope"))
            .await
            .is_err()
    );
    client.cancel().await.ok();
    daemon.stop().await;
}

/// Does the image still exist?
async fn image_exists(client: &Client, id: &str) -> bool {
    let r = call_operation(client, "getImage", json!({"id": id})).await;
    r.is_error != Some(true)
}

#[tokio::test(flavor = "multi_thread")]
async fn confirmation_accept_decline_and_no_elicitation_on_both_protocol_versions() {
    let daemon = Daemon::start(|_| {}).await;
    let token = daemon.token("agent", Scope::Admin);
    for stateless in [false, true] {
        // A client that can ask its user and the user accepts.
        let (agent, _rx) = Agent::new(Some(ElicitationAction::Accept));
        let seen = agent.seen.clone();
        let client = daemon.client(agent, Some(&token), stateless).await;
        connect_sim(&client).await;
        let (image, _) = capture(&client).await;
        let r = call_operation(&client, "deleteImage", json!({"id": image})).await;
        assert_ne!(r.is_error, Some(true), "accepted: {}", text(&r));
        assert!(
            !image_exists(&client, &image).await,
            "accepted delete happened"
        );
        assert_eq!(seen.lock().unwrap().elicitations.len(), 1);
        client.cancel().await.ok();

        // The user declines: the call is refused and nothing changes.
        let (agent, _rx) = Agent::new(Some(ElicitationAction::Decline));
        let seen = agent.seen.clone();
        let client = daemon.client(agent, Some(&token), stateless).await;
        let (image, _) = capture(&client).await;
        let r = call_operation(&client, "deleteImage", json!({"id": image})).await;
        assert_eq!(r.is_error, Some(true), "declined");
        assert!(
            text(&r).contains("mcp-confirmation-declined"),
            "{}",
            text(&r)
        );
        assert!(
            image_exists(&client, &image).await,
            "a declined delete changed nothing"
        );
        assert_eq!(seen.lock().unwrap().elicitations.len(), 1);
        // `confirm: true` does not override a client that asks its user.
        let r = call(
            &client,
            "call_operation",
            json!({"operationId": "deleteImage", "arguments": {"id": image}, "confirm": true}),
        )
        .await;
        assert_eq!(r.is_error, Some(true));
        assert!(image_exists(&client, &image).await);
        client.cancel().await.ok();

        // A client that cannot ask: refused with the reason, then `confirm: true` runs it.
        let (agent, _rx) = Agent::new(None);
        let client = daemon.client(agent, Some(&token), stateless).await;
        let r = call_operation(&client, "deleteImage", json!({"id": image})).await;
        assert_eq!(r.is_error, Some(true));
        assert!(
            text(&r).contains("mcp-confirmation-required"),
            "{}",
            text(&r)
        );
        assert!(
            image_exists(&client, &image).await,
            "an unconfirmed delete changed nothing"
        );
        let r = call(
            &client,
            "call_operation",
            json!({"operationId": "deleteImage", "arguments": {"id": image}, "confirm": true}),
        )
        .await;
        assert_ne!(r.is_error, Some(true), "{}", text(&r));
        assert!(!image_exists(&client, &image).await);
        client.cancel().await.ok();
    }
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn safety_tools_and_reads_never_ask() {
    let daemon = Daemon::start(|_| {}).await;
    let token = daemon.token("agent", Scope::Admin);
    let (agent, _rx) = Agent::new(Some(ElicitationAction::Decline));
    let seen = agent.seen.clone();
    let client = daemon.client(agent, Some(&token), false).await;
    connect_sim(&client).await;
    for (tool, args) in [
        ("secure_observatory", json!({"wait_seconds": 30})),
        ("stop_all", json!({})),
        ("get_status", json!({})),
    ] {
        let r = call(&client, tool, args).await;
        assert_ne!(r.is_error, Some(true), "{tool}: {}", text(&r));
    }
    assert!(
        seen.lock().unwrap().elicitations.is_empty(),
        "nothing was asked"
    );
    // `force` is an override and asks.
    let r = call(&client, "park_mount", json!({"force": true})).await;
    assert_eq!(r.is_error, Some(true), "the user declined `force`");
    assert_eq!(seen.lock().unwrap().elicitations.len(), 1);
    client.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sequencer_toolset_has_one_tool_per_available_item_type() {
    let daemon = Daemon::start(|c| {
        c.mcp.toolsets = vec!["core".to_owned(), "sequencer".to_owned()];
    })
    .await;
    let token = daemon.token("agent", Scope::Control);
    let (agent, _rx) = Agent::new(None);
    let client = daemon.client(agent, Some(&token), false).await;
    let types = json_of(&call_operation(&client, "listSequenceItemTypes", json!({})).await);
    let types = types
        .as_array()
        .cloned()
        .or_else(|| types.get("items").and_then(Value::as_array).cloned())
        .or_else(|| serde_json::from_str::<Vec<Value>>(&text_of_value(&types)).ok())
        .expect("item types");
    let available: Vec<&Value> = types
        .iter()
        .filter(|t| t.pointer("/availability/status").and_then(Value::as_str) == Some("available"))
        .collect();
    let tools = client.list_all_tools().await.unwrap();
    let seq: Vec<_> = tools
        .iter()
        .filter(|t| t.name.starts_with("seq_add_"))
        .collect();
    assert_eq!(
        seq.len(),
        available.len(),
        "one tool per available item type"
    );
    assert_ne!(seq.len(), 0);

    // Adding an item changes the loaded sequence.
    let before = node_count(&client).await;
    let wait = seq
        .iter()
        .find(|t| t.name == "seq_add_utility_wait")
        .expect("utility.wait has a tool");
    let r = call(&client, &wait.name, json!({"params": {"seconds": 1}})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert_eq!(node_count(&client).await, before + 1);

    // A read-only caller does not see the tools.
    let read = daemon.token("reader", Scope::Read);
    let (agent, _rx) = Agent::new(None);
    let reader = daemon.client(agent, Some(&read), false).await;
    let tools = reader.list_all_tools().await.unwrap();
    assert!(tools.iter().all(|t| !t.name.starts_with("seq_add_")));
    reader.cancel().await.ok();
    client.cancel().await.ok();
    daemon.stop().await;
}

fn text_of_value(v: &Value) -> String {
    v.to_string()
}

async fn node_count(client: &Client) -> usize {
    fn count(node: &Value) -> usize {
        1 + ["items", "conditions", "triggers"]
            .iter()
            .filter_map(|k| node.get(*k).and_then(Value::as_array))
            .flatten()
            .map(count)
            .sum::<usize>()
    }
    let tree = json_of(&call_operation(client, "getSequencerTree", json!({})).await);
    count(&tree["root"])
}
