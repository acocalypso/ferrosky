// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The MCP endpoint end to end: an `rmcp` client talks Streamable HTTP to a daemon core served
//! on `127.0.0.1` with the simulator. Remote peers are simulated with `ConnectInfo`.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use ferrosky_app::config::{DaemonConfig, TlsConfig};
use ferrosky_app::paths::Roots;
use ferrosky_app::tokens::TokenStore;
use ferrosky_app::{Core, CoreHandle, CoreOptions, InstanceIdentity, logging};
use ferrosky_mcp::catalogue::Catalogue;
use ferrosky_proto::Scope;
use http_body_util::BodyExt as _;
use rcgen::{BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair};
use rmcp::model::{CallToolRequestParams, CallToolResult, ProtocolVersion, Tool};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{
    ClientHandler, ClientLifecycleMode, ClientServiceExt as _, RoleClient, ServiceExt as _,
};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Default)]
struct Agent;

impl ClientHandler for Agent {}

type Client = RunningService<RoleClient, Agent>;

struct Daemon {
    _dir: tempfile::TempDir,
    core: CoreHandle,
    addr: SocketAddr,
    tls: bool,
    ca: Option<String>,
    server: JoinHandle<anyhow::Result<()>>,
}

async fn test_identity(dir: &Path) -> (TlsConfig, String) {
    let mut ca = CertificateParams::default();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca, ca_key);
    let mut leaf = CertificateParams::new(vec!["127.0.0.1".into()]).unwrap();
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_key = KeyPair::generate().unwrap();
    let leaf_cert = leaf.signed_by(&leaf_key, &issuer).unwrap();
    let cert = dir.join("server.pem");
    let key = dir.join("key.pem");
    tokio::fs::write(&cert, leaf_cert.pem()).await.unwrap();
    tokio::fs::write(&key, leaf_key.serialize_pem())
        .await
        .unwrap();
    (TlsConfig { cert, key }, ca_cert.pem())
}

impl Daemon {
    async fn start(configure: impl FnOnce(&mut DaemonConfig)) -> Self {
        Self::start_with(false, configure).await
    }

    async fn start_with(tls: bool, configure: impl FnOnce(&mut DaemonConfig)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut config = DaemonConfig {
            sim: Some(json!({"camera": {"width": 320, "height": 240}})),
            ..DaemonConfig::default()
        };
        config.security.bind = vec![addr.ip()];
        let mut ca = None;
        if tls {
            let (identity, pem) = test_identity(dir.path()).await;
            config.api.tls = Some(identity);
            ca = Some(pem);
        }
        configure(&mut config);
        let paths = Roots::under(dir.path()).paths("mcp-test");
        paths.ensure_dirs().unwrap();
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "mcp-test".to_owned(),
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
            tls,
            ca,
            server,
        }
    }

    fn base(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        format!("{scheme}://{}", self.addr)
    }

    fn mcp_url(&self) -> String {
        format!("{}/mcp", self.base())
    }

    fn token(&self, name: &str, scope: Scope) -> String {
        self.core.tokens().create(name, scope, None).unwrap()
    }

    async fn stop(self) {
        self.core.request_shutdown();
        let _ = tokio::time::timeout(TIMEOUT, self.server).await;
    }
}

fn config(url: &str, token: Option<&str>) -> StreamableHttpClientTransportConfig {
    let config = StreamableHttpClientTransportConfig::with_uri(url);
    match token {
        Some(token) => config.auth_header(token),
        None => config,
    }
}

async fn connect(url: &str, token: Option<&str>, stateless: bool) -> Client {
    let transport = StreamableHttpClientTransport::from_config(config(url, token));
    let service = if stateless {
        Agent
            .serve_with_lifecycle(
                transport,
                ClientLifecycleMode::Discover {
                    preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                },
            )
            .await
    } else {
        Agent.serve(transport).await
    };
    service.expect("MCP client initializes")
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

async fn call_operation(client: &Client, operation_id: &str, arguments: Value) -> CallToolResult {
    call(
        client,
        "call_operation",
        json!({"operationId": operation_id, "arguments": arguments}),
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

fn names(tools: &[Tool]) -> Vec<String> {
    let mut names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    names
}

fn initialize_body() -> Value {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}
        }
    })
}

/// POST to the assembled router as a peer at `peer`.
async fn post_mcp(daemon: &Daemon, peer: [u8; 4], headers: &[(&str, &str)]) -> (StatusCode, Value) {
    let app = ferrosky_api::router(daemon.core.clone());
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, "127.0.0.1:7420")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .extension(ConnectInfo(SocketAddr::from((peer, 40_000))));
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .oneshot(
            builder
                .body(Body::from(initialize_body().to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    let value = serde_json::from_str(&text).unwrap_or(Value::String(text.into_owned()));
    (status, value)
}

#[tokio::test(flavor = "multi_thread")]
async fn initializes_over_both_protocol_versions_without_a_token() {
    let daemon = Daemon::start(|_| {}).await;
    for (stateless, version) in [
        (false, ProtocolVersion::V_2025_11_25),
        (true, ProtocolVersion::V_2026_07_28),
    ] {
        let client = connect(&daemon.mcp_url(), None, stateless).await;
        let info = client.peer_info().expect("negotiated");
        assert_eq!(info.protocol_version, version);
        let tools = client.list_all_tools().await.unwrap();
        let listed = names(&tools);
        assert!(listed.contains(&"call_operation".to_owned()));
        assert!(listed.contains(&"list_operations".to_owned()));
        // A read-only caller sees the read tools of the curated set and none that act.
        assert!(listed.contains(&"get_status".to_owned()));
        assert!(!listed.contains(&"stop_all".to_owned()));
        assert!(!listed.contains(&"slew_mount".to_owned()));

        // A loopback caller without a token is read-only.
        let principal = call_operation(&client, "principal", json!({})).await;
        assert_eq!(principal.is_error, Some(false), "{}", text(&principal));
        let principal = principal.structured_content.unwrap();
        assert_eq!(principal["kind"], "tokenless");
        assert_eq!(principal["scope"], "read");
        assert_eq!(principal["name"], "loopback");
        client.cancel().await.ok();
    }
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_set_the_scope_and_tokenless_scope_is_configurable() {
    let daemon = Daemon::start(|c| c.mcp.tokenless_scope = Scope::Control).await;
    let tokenless = connect(&daemon.mcp_url(), None, false).await;
    let principal = call_operation(&tokenless, "principal", json!({})).await;
    assert_eq!(principal.structured_content.unwrap()["scope"], "control");
    tokenless.cancel().await.ok();

    for (name, scope) in [
        ("reader", "read"),
        ("operator", "control"),
        ("boss", "admin"),
    ] {
        let parsed = Scope::parse(scope).unwrap();
        let token = daemon.token(name, parsed);
        let client = connect(&daemon.mcp_url(), Some(&token), false).await;
        let principal = call_operation(&client, "principal", json!({})).await;
        let principal = principal.structured_content.unwrap();
        assert_eq!(principal["kind"], "token");
        assert_eq!(principal["scope"], scope);
        assert_eq!(principal["name"], name);
        assert!(!principal.to_string().contains(&token));
        client.cancel().await.ok();
    }
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_is_switched_at_run_time() {
    let daemon = Daemon::start(|_| {}).await;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let route = daemon.mcp_url().replace("/mcp", "/api/v1/system/mcp");
    let put = async |body: Value| {
        let response = http.put(&route).json(&body).send().await.unwrap();
        assert_eq!(response.status(), 200);
        response.json::<Value>().await.unwrap()
    };
    let scope = async |client: &Client| {
        let principal = call_operation(client, "principal", json!({})).await;
        principal.structured_content.unwrap()["scope"].clone()
    };

    // The scope without a token changes under an open connection.
    let client = connect(&daemon.mcp_url(), None, false).await;
    assert_eq!(scope(&client).await, "read");
    let state = put(json!({"tokenlessScope": "control"})).await;
    assert_eq!(
        state,
        json!({"available": true, "enabled": true, "tokenlessScope": "control", "toolsets": []})
    );
    assert_eq!(scope(&client).await, "control");
    let core = client.list_all_tools().await.unwrap().len();
    client.cancel().await.ok();

    // More toolsets: a new connection sees their tools.
    put(json!({"toolsets": ["sequencer", "operations"]})).await;
    let client = connect(&daemon.mcp_url(), None, false).await;
    let all = client.list_all_tools().await.unwrap().len();
    assert!(all > core, "{all} > {core}");
    client.cancel().await.ok();

    // Off says so, in the answer and in the capabilities.
    let state = put(json!({"enabled": false})).await;
    assert_eq!(state["toolsets"], json!(["operations", "sequencer"]));
    let answer = http.post(daemon.mcp_url()).send().await.unwrap();
    assert_eq!(answer.status(), 403);
    assert!(answer.text().await.unwrap().contains("mcp-switched-off"));
    let capabilities = route.replace("/system/mcp", "/system/capabilities");
    let capabilities: Value = http
        .get(capabilities)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(capabilities["mcpEnabled"], false);

    put(json!({"enabled": true, "toolsets": []})).await;
    let client = connect(&daemon.mcp_url(), None, false).await;
    assert_eq!(client.list_all_tools().await.unwrap().len(), core);
    client.cancel().await.ok();

    // An MCP client cannot raise its own rights.
    let token = daemon.token("boss", Scope::Admin);
    let client = connect(&daemon.mcp_url(), Some(&token), false).await;
    let refused = call_operation(&client, "set_mcp_server", json!({"body": {}})).await;
    assert_eq!(refused.is_error, Some(true));
    client.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_call_is_an_error_result_with_the_reason() {
    let daemon = Daemon::start(|_| {}).await;
    let client = connect(&daemon.mcp_url(), None, false).await;
    // Tokenless is read-only: starting a capture needs `control`.
    let refused = call_operation(
        &client,
        "startCapture",
        json!({"body": {"exposureS": 0.01}}),
    )
    .await;
    assert_eq!(refused.is_error, Some(true));
    let message = text(&refused);
    assert!(message.contains("403"), "{message}");
    assert!(message.contains("auth-scope-required"), "{message}");
    assert!(message.contains("scope `control` is required"), "{message}");

    // A missing object: 404 carries code and detail.
    let missing = call_operation(&client, "get_job", json!({"id": Uuid::now_v7()})).await;
    assert_eq!(missing.is_error, Some(true));
    assert!(text(&missing).contains("404"), "{}", text(&missing));

    // Bad arguments are reported, not sent.
    let invalid = call_operation(&client, "get_job", json!({})).await;
    assert_eq!(invalid.is_error, Some(true));
    assert!(text(&invalid).contains("`id` is required"));
    let unknown = call_operation(&client, "no_such_operation", json!({})).await;
    assert_eq!(unknown.is_error, Some(true));
    client.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_callers_need_a_token() {
    let daemon = Daemon::start(|_| {}).await;
    let (status, body) = post_mcp(&daemon, [192, 168, 1, 50], &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["reason"], "auth-token-required");

    let (status, body) = post_mcp(
        &daemon,
        [192, 168, 1, 50],
        &[(header::AUTHORIZATION.as_str(), "Bearer wrong")],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    let token = daemon.token("remote", Scope::Read);
    let bearer = format!("Bearer {token}");
    let (status, _) = post_mcp(
        &daemon,
        [192, 168, 1, 50],
        &[(header::AUTHORIZATION.as_str(), &bearer)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The same peer is refused by `allowFrom` before anything else.
    daemon.stop().await;
    let daemon =
        Daemon::start(|c| c.security.allow_from = vec!["10.0.0.0/8".parse().unwrap()]).await;
    let token = daemon.token("remote", Scope::Read);
    let bearer = format!("Bearer {token}");
    let (status, body) = post_mcp(
        &daemon,
        [192, 168, 1, 50],
        &[(header::AUTHORIZATION.as_str(), &bearer)],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["reason"], "auth-address-not-allowed");
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn foreign_browser_origins_are_refused() {
    let daemon = Daemon::start(|c| {
        c.mcp.allowed_origins = vec!["https://planner.example.org".to_owned()];
    })
    .await;
    let origin = header::ORIGIN.as_str();
    for allowed in [
        "http://localhost:5173",
        "http://127.0.0.1:7420",
        "http://192.168.1.20:3000",
        "http://observatory.local",
        "https://planner.example.org",
    ] {
        let (status, body) = post_mcp(&daemon, [127, 0, 0, 1], &[(origin, allowed)]).await;
        assert_eq!(status, StatusCode::OK, "{allowed}: {body}");
    }
    for refused in ["https://evil.example.com", "http://8.8.8.8", "null"] {
        let (status, body) = post_mcp(&daemon, [127, 0, 0, 1], &[(origin, refused)]).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(body["reason"], "mcp-origin-not-allowed", "{refused}");
    }
    // No Origin header: an agent client, not a browser.
    let (status, _) = post_mcp(&daemon, [127, 0, 0, 1], &[]).await;
    assert_eq!(status, StatusCode::OK);
    daemon.stop().await;
}

fn raw_client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

async fn raw_initialize(url: &str) -> reqwest::Response {
    raw_client()
        .post(url)
        .header("accept", "application/json, text/event-stream")
        .json(&initialize_body())
        .send()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_session_limit_holds_and_frees_a_slot_on_close() {
    let daemon = Daemon::start(|c| c.mcp.max_sessions = 1).await;
    let first = connect(&daemon.mcp_url(), None, false).await;

    let refused = raw_initialize(&daemon.mcp_url()).await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    let problem: Value = refused.json().await.unwrap();
    assert_eq!(problem["reason"], "mcp-session-limit");

    // The stateless protocol has no sessions and is not counted.
    let stateless = connect(&daemon.mcp_url(), None, true).await;
    let stateless_names = names(&stateless.list_all_tools().await.unwrap());
    assert!(stateless_names.contains(&"call_operation".to_owned()));
    assert!(stateless_names.contains(&"get_status".to_owned()));
    stateless.cancel().await.ok();

    first.cancel().await.ok();
    let mut opened = false;
    for _ in 0..40 {
        if raw_initialize(&daemon.mcp_url()).await.status() == StatusCode::OK {
            opened = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(opened, "closing a session frees its slot");
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_session_expires() {
    let daemon = Daemon::start(|c| c.mcp.session_idle_s = 1).await;
    let response = raw_initialize(&daemon.mcp_url()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let session = response
        .headers()
        .get("mcp-session-id")
        .expect("session id")
        .to_str()
        .unwrap()
        .to_owned();
    let ping = || {
        raw_client()
            .post(daemon.mcp_url())
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &session)
            .header("mcp-protocol-version", "2025-11-25")
            .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}))
            .send()
    };
    assert_eq!(ping().await.unwrap().status(), StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(3500)).await;
    assert_eq!(ping().await.unwrap().status(), StatusCode::NOT_FOUND);
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn works_over_tls_with_the_test_certificate() {
    let daemon = Daemon::start_with(true, |_| {}).await;
    let ca = reqwest::Certificate::from_pem(daemon.ca.as_ref().unwrap().as_bytes()).unwrap();
    let trusted = reqwest::Client::builder()
        .no_proxy()
        .tls_certs_only([ca])
        .build()
        .unwrap();
    let transport =
        StreamableHttpClientTransport::with_client(trusted, config(&daemon.mcp_url(), None));
    let client = Agent.serve(transport).await.expect("TLS handshake");
    let principal = call_operation(&client, "principal", json!({})).await;
    assert_eq!(principal.structured_content.unwrap()["kind"], "tokenless");
    client.cancel().await.ok();

    // Without the CA the handshake fails.
    let untrusted = reqwest::Client::builder().no_proxy().build().unwrap();
    let transport =
        StreamableHttpClientTransport::with_client(untrusted, config(&daemon.mcp_url(), None));
    assert!(Agent.serve(transport).await.is_err());
    daemon.stop().await;
}

fn operations_toolset(c: &mut DaemonConfig) {
    c.mcp.toolsets = vec!["core".to_owned(), "operations".to_owned()];
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_list_hides_what_the_scope_does_not_allow() {
    let daemon = Daemon::start(operations_toolset).await;
    let read = connect(&daemon.mcp_url(), None, false).await;
    let read_tools = read.list_all_tools().await.unwrap();
    let read_names = names(&read_tools);
    assert!(read_names.contains(&"api_info".to_owned()));
    assert!(!read_names.contains(&"api_startCapture".to_owned()));
    assert!(!read_names.contains(&"api_shutdown".to_owned()));

    let control_token = daemon.token("operator", Scope::Control);
    let control = connect(&daemon.mcp_url(), Some(&control_token), false).await;
    let control_names = names(&control.list_all_tools().await.unwrap());
    assert!(control_names.contains(&"api_startCapture".to_owned()));
    assert!(!control_names.contains(&"api_shutdown".to_owned()));

    let admin_token = daemon.token("boss", Scope::Admin);
    let admin = connect(&daemon.mcp_url(), Some(&admin_token), false).await;
    let admin_tools = admin.list_all_tools().await.unwrap();
    assert!(names(&admin_tools).contains(&"api_shutdown".to_owned()));
    assert!(admin_tools.len() > control_names.len());
    assert!(control_names.len() > read_names.len());

    // Annotations and the scope marker.
    let capture = admin_tools
        .iter()
        .find(|t| t.name == "api_startCapture")
        .unwrap();
    let annotations = capture.annotations.as_ref().unwrap();
    assert_eq!(annotations.read_only_hint, Some(false));
    assert_eq!(annotations.destructive_hint, Some(false));
    assert_eq!(
        capture.meta.as_ref().unwrap().0["x-ferrosky-scope"],
        "control"
    );
    let shutdown = admin_tools
        .iter()
        .find(|t| t.name == "api_shutdown")
        .unwrap();
    assert_eq!(
        shutdown.annotations.as_ref().unwrap().destructive_hint,
        Some(true)
    );
    let info = admin_tools.iter().find(|t| t.name == "api_info").unwrap();
    assert_eq!(
        info.annotations.as_ref().unwrap().read_only_hint,
        Some(true)
    );

    // `list_operations` hides operations above the scope too.
    let listed = call(&read, "list_operations", json!({"query": "capture"})).await;
    let listed = listed.structured_content.unwrap();
    assert!(
        listed["operations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|op| op["scope"] == "read")
    );
    for client in [read, control, admin] {
        client.cancel().await.ok();
    }
    daemon.stop().await;
}

fn check_ref_targets(schema: &Value, root: &Value, tool: &str) {
    match schema {
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get("$ref") {
                let name = reference
                    .strip_prefix("#/$defs/")
                    .unwrap_or_else(|| panic!("{tool}: foreign reference {reference}"));
                assert!(
                    root.pointer(&format!("/$defs/{name}")).is_some(),
                    "{tool}: dangling reference {reference}"
                );
            }
            for child in map.values() {
                check_ref_targets(child, root, tool);
            }
        }
        Value::Array(items) => {
            for child in items {
                check_ref_targets(child, root, tool);
            }
        }
        _ => {}
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_generated_schema_is_valid_json_schema_2020_12() {
    let daemon = Daemon::start(operations_toolset).await;
    let token = daemon.token("boss", Scope::Admin);
    let client = connect(&daemon.mcp_url(), Some(&token), false).await;
    let tools = client.list_all_tools().await.unwrap();

    let document = serde_json::to_value(ferrosky_api::docs::openapi()).unwrap();
    let catalogue = Catalogue::from_openapi(&document);
    assert!(
        catalogue.problems().is_empty(),
        "{:?}",
        catalogue.problems()
    );
    assert_eq!(
        tools.len(),
        catalogue.operations().len() + 2 + ferrosky_mcp::core_specs().len()
    );
    assert!(
        tools.len() > 300,
        "the whole API is exposed: {}",
        tools.len()
    );

    let catalogue_outputs = catalogue
        .operations()
        .iter()
        .filter(|o| o.output_schema.is_some())
        .count();
    assert!(
        catalogue_outputs > 100,
        "catalogue output schemas: {catalogue_outputs}"
    );
    let mut with_output = 0;
    let mut jobs = 0;
    for tool in &tools {
        let name = tool.name.as_ref();
        let input = Value::Object((*tool.input_schema).clone());
        jsonschema::draft202012::meta::validate(&input)
            .unwrap_or_else(|e| panic!("{name}: invalid input schema: {e}"));
        jsonschema::draft202012::new(&input)
            .unwrap_or_else(|e| panic!("{name}: input schema does not compile: {e}"));
        check_ref_targets(&input, &input, name);
        assert_eq!(input["type"], "object", "{name}");
        if input["properties"].get("waitS").is_some() {
            jobs += 1;
            assert_eq!(input["properties"]["waitS"]["default"], 30);
            assert_eq!(input["properties"]["waitS"]["maximum"], 55);
        }
        if let Some(output) = &tool.output_schema {
            with_output += 1;
            let output = Value::Object((**output).clone());
            jsonschema::draft202012::meta::validate(&output)
                .unwrap_or_else(|e| panic!("{name}: invalid output schema: {e}"));
            jsonschema::draft202012::new(&output)
                .unwrap_or_else(|e| panic!("{name}: output schema does not compile: {e}"));
            check_ref_targets(&output, &output, name);
        }
    }
    assert!(with_output > 100, "output schemas: {with_output}");
    assert!(jobs > 20, "job operations: {jobs}");
    client.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_backend_serves_the_openapi_document_of_the_daemon() {
    let daemon = Daemon::start(|_| {}).await;
    let served: Value = raw_client()
        .get(format!("{}/api/v1/openapi.json", daemon.base()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        served,
        serde_json::to_value(ferrosky_api::docs::openapi()).unwrap()
    );
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_smoke_loop_of_get_operations_matches_rest() {
    let daemon = Daemon::start(|_| {}).await;
    let token = daemon.token("boss", Scope::Admin);
    let client = connect(&daemon.mcp_url(), Some(&token), false).await;

    let document = serde_json::to_value(ferrosky_api::docs::openapi()).unwrap();
    let catalogue = Catalogue::from_openapi(&document);
    let rest = raw_client();
    let mut compared = 0;
    for op in catalogue.operations() {
        // Only GET operations that need no arguments; skip long pollers and live streams.
        if !op.read_only() || op.params.iter().any(|p| p.required) {
            continue;
        }
        if ["/events", "/system/logs"]
            .iter()
            .any(|p| op.path.starts_with(p))
        {
            continue;
        }
        let url = format!("{}/api/v1{}", daemon.base(), op.path);
        let direct = rest.get(&url).bearer_auth(&token).send().await.unwrap();
        let status = direct.status();
        let result = call_operation(&client, &op.operation_id, json!({})).await;
        assert_eq!(
            result.is_error == Some(true),
            status.as_u16() >= 400,
            "{} {}: REST {status}, MCP {}",
            op.operation_id,
            op.path,
            text(&result).chars().take(200).collect::<String>()
        );
        compared += 1;
    }
    assert!(compared > 40, "compared {compared} operations");
    client.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_capture_with_a_short_wait_returns_a_running_job() {
    let daemon = Daemon::start(operations_toolset).await;
    let job = daemon
        .core
        .connect_job(ferrosky_core::kind::DeviceKind::Camera, None)
        .unwrap();
    daemon
        .core
        .jobs()
        .wait(job.id, Duration::from_secs(10))
        .await
        .unwrap();
    let token = daemon.token("operator", Scope::Control);
    let client = connect(&daemon.mcp_url(), Some(&token), false).await;

    let started = tokio::time::Instant::now();
    let running = call(
        &client,
        "api_startCapture",
        json!({"body": {"exposureS": 6.0, "save": false}, "waitS": 1}),
    )
    .await;
    assert_eq!(running.is_error, Some(false), "{}", text(&running));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "returned after the wait"
    );
    let job = running.structured_content.clone().unwrap();
    assert!(
        matches!(job["state"].as_str(), Some("running" | "queued")),
        "{job}"
    );
    let id = job["id"].as_str().unwrap().to_owned();
    assert!(text(&running).contains("Location: /api/v1/jobs/"));

    // Cancel it through `call_operation` and wait for the camera to be free again.
    let cancelled = call_operation(&client, "cancel_job", json!({"id": id})).await;
    assert_eq!(cancelled.is_error, Some(false), "{}", text(&cancelled));

    // A short exposure with the default wait comes back finished.
    let mut finished = None;
    for _ in 0..20 {
        let done = call_operation(
            &client,
            "startCapture",
            json!({"body": {"exposureS": 0.01, "save": false}}),
        )
        .await;
        if done.is_error == Some(false) {
            finished = done.structured_content;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let finished = finished.expect("a finished capture");
    assert_eq!(finished["state"], "succeeded", "{finished}");
    client.cancel().await.ok();
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn list_operations_describes_one_operation_with_its_schemas() {
    let daemon = Daemon::start(|_| {}).await;
    let client = connect(&daemon.mcp_url(), None, false).await;
    let detail = call(
        &client,
        "list_operations",
        json!({"operationId": "get_job"}),
    )
    .await;
    let detail = detail.structured_content.unwrap();
    assert_eq!(detail["path"], "/jobs/{id}");
    assert_eq!(detail["inputSchema"]["required"], json!(["id"]));
    assert!(detail["outputSchema"].is_object());
    let hidden = call(
        &client,
        "list_operations",
        json!({"operationId": "startCapture"}),
    )
    .await;
    assert_eq!(hidden.is_error, Some(true));
    client.cancel().await.ok();
    daemon.stop().await;
}
