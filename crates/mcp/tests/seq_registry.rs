// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The `sequencer` toolset follows the registry: an extension type gets a tool and the clients
//! get `tools/list_changed`. A fake backend stands in for the daemon so the registry can change.

use axum::Router;
use axum::middleware::{self, Next};
use axum::routing::any_service;
use ferrosky_mcp::{
    Backend, Caller, CallerKind, McpEvent, McpService, McpSettings, OperationCall, OperationOutcome,
};
use ferrosky_proto::Scope;
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream};
use rmcp::model::{ClientConfig, Implementation, SubscriptionFilter};
use rmcp::service::{NotificationContext, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{
    ClientHandler, ClientLifecycleMode, ClientServiceExt as _, RoleClient, ServiceExt as _,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn item(kind: &str, category: &str, available: bool) -> Value {
    let availability = if available {
        json!({"status": "available"})
    } else {
        json!({"status": "unavailable", "reason": "later"})
    };
    json!({
        "kind": kind, "category": category, "displayName": kind,
        "paramsSchema": {"type": "object", "properties": {"seconds": {"type": "number"}}},
        "availability": availability
    })
}

struct Fake {
    types: Mutex<Value>,
    events: tokio::sync::broadcast::Sender<McpEvent>,
}

impl Fake {
    fn new(types: Value) -> Arc<Self> {
        Arc::new(Self {
            types: Mutex::new(types),
            events: tokio::sync::broadcast::Sender::new(8),
        })
    }
}

impl Backend for Fake {
    fn openapi(&self) -> Value {
        let ok = json!({"200": {"description": "ok"}});
        json!({"openapi": "3.1.0", "info": {"title": "t", "version": "1"}, "paths": {
            "/sequencer/item-types": {"get": {"operationId": "listSequenceItemTypes",
                "security": [{"bearer": ["read"]}], "responses": ok}},
            "/sequencer/state": {"get": {"operationId": "getSequencerState",
                "security": [{"bearer": ["read"]}], "responses": ok}},
        }})
    }

    fn call(&self, call: OperationCall) -> BoxFuture<'_, OperationOutcome> {
        let body = if call.path_and_query.starts_with("/sequencer/item-types") {
            self.types.lock().unwrap().to_string()
        } else {
            json!({"status": "idle"}).to_string()
        };
        Box::pin(async move {
            OperationOutcome {
                status: 200,
                content_type: Some("application/json".to_owned()),
                headers: Vec::new(),
                body: body.into_bytes(),
            }
        })
    }

    fn events(&self, _topics: Vec<String>, _after: Option<u64>) -> BoxStream<'static, McpEvent> {
        let events = self.events.subscribe();
        Box::pin(stream::unfold(events, |mut events| async move {
            Some((events.recv().await.ok()?, events))
        }))
    }
}

#[derive(Clone, Default)]
struct Agent {
    changed: Arc<AtomicUsize>,
}

impl ClientHandler for Agent {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            rmcp::model::ClientCapabilities::default(),
            Implementation::new("seq-registry-test", "1"),
        )
    }

    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.changed.fetch_add(1, Ordering::SeqCst);
    }
}

async fn serve(backend: Arc<Fake>) -> (McpService, String) {
    let service = McpService::new(
        backend,
        McpSettings {
            toolsets: vec!["core".to_owned(), "sequencer".to_owned()],
            ..McpSettings::default()
        },
    );
    let app = Router::new()
        .route_service("/mcp", any_service(service.clone()))
        .layer(middleware::from_fn(
            |mut req: axum::extract::Request, next: Next| async move {
                req.extensions_mut().insert(Caller {
                    name: "test".to_owned(),
                    scope: Scope::Control,
                    kind: CallerKind::Token,
                });
                next.run(req).await
            },
        ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    (service, format!("http://{addr}/mcp"))
}

async fn seq_names(client: &RunningService<RoleClient, Agent>) -> Vec<String> {
    let mut names: Vec<String> = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .filter(|n| n.starts_with("seq_add_"))
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn an_extension_type_appears_with_a_list_changed_notification() {
    let backend = Fake::new(json!([
        item("imaging.takeExposure", "instruction", true),
        item("future.thing", "instruction", false),
    ]));
    let (service, url) = serve(backend.clone()).await;

    // Protocol 2025-11-25: the session gets the notification unasked.
    let agent = Agent::default();
    let changed = agent.changed.clone();
    let client = agent
        .serve(StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(url.clone()),
        ))
        .await
        .unwrap();
    assert_eq!(seq_names(&client).await, ["seq_add_imaging_takeExposure"]);
    assert!(!service.registry_changed().await, "nothing changed yet");

    // An extension registers a type.
    backend
        .types
        .lock()
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(item("example.customAction", "instruction", true));
    assert!(service.registry_changed().await);
    tokio::time::timeout(Duration::from_secs(3), async {
        while changed.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("tools/list_changed arrives");
    assert_eq!(
        seq_names(&client).await,
        [
            "seq_add_example_customAction",
            "seq_add_imaging_takeExposure"
        ]
    );
    assert!(
        !service.registry_changed().await,
        "the same registry is no change"
    );

    // Protocol 2026-07-28: a listen request asks for the notification.
    let stateless = Agent::default()
        .serve_with_lifecycle(
            StreamableHttpClientTransport::from_config(
                StreamableHttpClientTransportConfig::with_uri(url),
            ),
            ClientLifecycleMode::Discover {
                preferred_versions: vec![rmcp::model::ProtocolVersion::V_2026_07_28],
            },
        )
        .await
        .unwrap();
    let mut subscription = stateless
        .listen(SubscriptionFilter::builder().tools_list_changed().build())
        .await
        .unwrap();
    backend
        .types
        .lock()
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(item("example.second", "condition", true));
    assert!(service.registry_changed().await);
    let note = tokio::time::timeout(Duration::from_secs(3), subscription.next())
        .await
        .expect("a list-changed on the listen stream")
        .unwrap()
        .expect("a notification");
    assert!(format!("{note:?}").contains("ToolListChanged"), "{note:?}");
    assert_eq!(seq_names(&stateless).await.len(), 3);
    drop(subscription);
    client.cancel().await.ok();
    stateless.cancel().await.ok();
}

/// Claude Desktop talks to a server outside the daemon, which has only the events.
#[tokio::test]
async fn a_server_on_streams_offers_the_steps_of_a_new_plugin() {
    let backend = Fake::new(json!([item("util.wait", "instruction", true)]));
    let settings = McpSettings {
        toolsets: vec!["core".to_owned(), "sequencer".to_owned()],
        ..McpSettings::default()
    };
    let caller = Caller {
        name: "desktop".to_owned(),
        scope: Scope::Control,
        kind: CallerKind::Token,
    };
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (input, output) = tokio::io::split(server);
    let serving = tokio::spawn(ferrosky_mcp::serve_stream(
        input,
        output,
        backend.clone(),
        settings,
        caller,
    ));
    let agent = Agent::default();
    let client = agent.clone().serve(client).await.unwrap();
    let names = async || -> Vec<String> {
        let tools = client.list_all_tools().await.unwrap();
        tools
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect()
    };
    let name = "seq_add_plugin_demo_count".to_owned();
    assert!(!names().await.contains(&name));

    let more = json!([
        item("util.wait", "instruction", true),
        item("plugin.demo.count", "instruction", true),
    ]);
    *backend.types.lock().unwrap() = more;
    let state = McpEvent {
        seq: 1,
        topic: "plugin.state".to_owned(),
        data: json!({"id": "demo", "state": "running"}),
    };
    backend.events.send(state).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while agent.changed.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the client hears about the new tool");
    assert!(names().await.contains(&name));
    client.cancel().await.unwrap();
    serving.await.unwrap().unwrap();
}
