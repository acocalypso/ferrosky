// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The MCP server: an `rmcp` handler over a [`Backend`], a tower service for Streamable HTTP and a
//! stdio entry point.
//!
//! Only this crate imports `rmcp`. The HTTP mount (in `ferrosky-api`) authenticates the request,
//! caps the scope and inserts a [`Caller`] as a request extension; the handler reads it back from
//! the request parts that `rmcp` hands to every request. Over stdio the caller is fixed at start.

#![expect(
    deprecated,
    reason = "MCP logging is deprecated for 2026-07-28 but still wanted for older clients"
)]

use crate::backend::{Backend, Caller, CallerKind, OperationCall};
use crate::catalogue::{Catalogue, ToolDef, ToolTarget};
use crate::confirm::{self, Need};
use crate::exec::{Runner, refusal};
use crate::hub::{Hub, ListenDeliver, PeerDeliver, Sub, severity_of};
use crate::output::{ToolOutput, from_outcome};
use crate::progress;
use crate::prompts::PROMPTS;
use crate::resources::{self, Content, ReadError};
use crate::seq_tools::{SeqTool, TOOLSET_SEQUENCER};
use base64::Engine as _;
use bytes::Bytes;
use futures::StreamExt as _;
use http::{Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use rmcp::ErrorData;
use rmcp::RoleServer;
use rmcp::ServerHandler;
use rmcp::ServiceExt as _;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ElicitRequest,
    ElicitRequestParams, ElicitationAction, ElicitationSchema, GetPromptRequestParams,
    GetPromptResponse, GetPromptResult, Implementation, InputRequest, InputRequests,
    InputRequiredResult, ListPromptsResult, ListResourceTemplatesResult, ListResourcesResult,
    ListToolsResult, MetaObject, PaginatedRequestParams, Prompt, PromptArgument, PromptMessage,
    ProtocolVersion, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ResourceTemplate, Role, ServerCapabilities, ServerConfig,
    SetLevelRequestParams, SubscribeRequestParams, SubscriptionFilter, Tool, ToolAnnotations,
    UnsubscribeRequestParams,
};
use rmcp::service::{NotificationContext, Peer, RequestContext, SubscriptionContext};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde_json::{Map, Value, json};
use std::convert::Infallible;
use std::fmt::Display;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tower::Service;

/// Reason id of a refused `initialize` because the session table is full.
pub const SESSION_LIMIT_REASON: &str = "mcp-session-limit";
/// Reason id of a call that needs a confirmation the client cannot ask for.
pub const CONFIRMATION_REQUIRED_REASON: &str = "mcp-confirmation-required";
/// Bytes read of a request that is refused anyway.
const REFUSED_BODY: usize = 64 * 1024;
/// Reason id of a call whose confirmation the user declined.
pub const CONFIRMATION_DECLINED_REASON: &str = "mcp-confirmation-declined";

/// Settings of the MCP server.
#[derive(Clone, Debug)]
pub struct McpSettings {
    /// Enabled toolsets (`core` is always on; `operations` and `sequencer` are opt-in).
    pub toolsets: Vec<String>,
    /// Most open sessions. A further `initialize` gets `503`.
    pub max_sessions: usize,
    /// A session without traffic ends after this long.
    pub session_idle: Duration,
    /// Resource updates are coalesced over this interval.
    pub update_interval: Duration,
    /// Cancelled when the daemon shuts down.
    pub cancel: CancellationToken,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            toolsets: vec![crate::TOOLSET_CORE.to_owned()],
            max_sessions: 8,
            session_idle: Duration::from_mins(15),
            update_interval: Duration::from_secs(1),
            cancel: CancellationToken::new(),
        }
    }
}

/// Pause before a server outside the daemon asks for its events again.
const RECONNECT: Duration = Duration::from_secs(5);

/// The catalogue and tool list, built when the first MCP request needs them.
struct Built {
    catalogue: Catalogue,
    tools: Vec<(ToolDef, Tool)>,
}

/// The `seq_add_*` tools for the item types the registry has now.
struct SeqSet {
    tools: Vec<SeqTool>,
    defs: Vec<(ToolDef, Tool)>,
}

struct Shared {
    backend: Arc<dyn Backend>,
    toolsets: Vec<String>,
    built: tokio::sync::OnceCell<Built>,
    hub: Arc<Hub>,
    seq: tokio::sync::Mutex<Option<Arc<SeqSet>>>,
    /// The caller of a transport without per-request authentication (stdio).
    fixed: Option<Caller>,
}

impl Shared {
    /// Build on first use, off the async workers. An idle daemon never pays for it, and the
    /// operations carry no schemas unless a tool of the `operations` toolset needs them.
    async fn built(&self) -> &Built {
        self.built
            .get_or_init(|| async {
                let backend = self.backend.clone();
                let toolsets = self.toolsets.clone();
                tokio::task::spawn_blocking(move || Built::new(backend.as_ref(), &toolsets))
                    .await
                    .unwrap_or_else(|_| Built {
                        catalogue: Catalogue::default(),
                        tools: Vec::new(),
                    })
            })
            .await
    }

    fn sequencer_on(&self) -> bool {
        self.toolsets.iter().any(|t| t == TOOLSET_SEQUENCER)
    }

    /// The sequencer tools: from the cache, or from the registry when `refresh` or empty.
    /// `None` when the toolset is off.
    async fn seq_set(&self, caller: &Caller, refresh: bool) -> Option<Arc<SeqSet>> {
        if !self.sequencer_on() {
            return None;
        }
        let mut cache = self.seq.lock().await;
        if let Some(set) = cache.as_ref()
            && !refresh
        {
            return Some(set.clone());
        }
        let built = self.built().await;
        let runner = Runner {
            backend: self.backend.as_ref(),
            catalogue: &built.catalogue,
            caller,
        };
        let types = match runner.call("listSequenceItemTypes", &json!({}), None).await {
            Ok(outcome) => serde_json::from_slice::<Value>(&outcome.body).unwrap_or_default(),
            Err(_) => return cache.clone(),
        };
        let tools = crate::seq_tools::from_item_types(&types);
        let defs = tools
            .iter()
            .enumerate()
            .map(|(i, tool)| {
                let def = tool.def(i);
                let listed = rmcp_tool(&def);
                (def, listed)
            })
            .collect();
        let set = Arc::new(SeqSet { tools, defs });
        *cache = Some(set.clone());
        Some(set)
    }

    /// Re-read the item types; tell the clients when the tools differ.
    async fn registry_changed(&self) -> bool {
        let caller = Caller {
            name: "mcp".to_owned(),
            scope: ferrosky_proto::Scope::Read,
            kind: CallerKind::Token,
        };
        let before = self.seq.lock().await.as_ref().map(|s| s.tools.clone());
        let Some(after) = self.seq_set(&caller, true).await else {
            return false;
        };
        let changed = before.as_ref() != Some(&after.tools);
        if changed {
            self.hub.tools_changed();
        }
        changed
    }

    /// Keep the tools of plugins current for a server outside the daemon.
    async fn follow_plugins(&self, cancel: CancellationToken) {
        if !self.sequencer_on() {
            return;
        }
        loop {
            let mut events = self.backend.events(vec!["plugin.state".to_owned()], None);
            loop {
                let event = tokio::select! {
                    () = cancel.cancelled() => return,
                    event = events.next() => event,
                };
                if event.is_none() {
                    break;
                }
                self.registry_changed().await;
            }
            // The daemon is gone or restarts: try again, and see what changed meanwhile.
            tokio::select! {
                () = cancel.cancelled() => return,
                () = tokio::time::sleep(RECONNECT) => {}
            }
            if self.seq.lock().await.is_some() {
                self.registry_changed().await;
            }
        }
    }
}

impl Built {
    fn new(backend: &dyn Backend, toolsets: &[String]) -> Self {
        let document = backend.openapi();
        let full = toolsets.iter().any(|t| t == crate::TOOLSET_OPERATIONS);
        let catalogue = if full {
            Catalogue::from_openapi(&document)
        } else {
            Catalogue::lean_from_openapi(&document)
        };
        for problem in catalogue.problems() {
            tracing::warn!(%problem, "MCP tool catalogue defect");
        }
        let tools = catalogue
            .tools(toolsets)
            .into_iter()
            .map(|def| {
                let tool = rmcp_tool(&def);
                (def, tool)
            })
            .collect();
        Self { catalogue, tools }
    }
}

/// The subscriber of one legacy session. It leaves the hub when the session ends.
struct SessionGuard {
    hub: Arc<Hub>,
    sub: Mutex<Option<Arc<Sub>>>,
}

impl SessionGuard {
    fn new(hub: Arc<Hub>) -> Self {
        Self {
            hub,
            sub: Mutex::new(None),
        }
    }

    fn ensure(&self, peer: &Peer<RoleServer>) -> Arc<Sub> {
        let mut slot = self.sub.lock().unwrap_or_else(PoisonError::into_inner);
        slot.get_or_insert_with(|| {
            let sub = Sub::spawn(PeerDeliver(peer.clone()));
            self.hub.add(sub.clone());
            sub
        })
        .clone()
    }

    fn current(&self) -> Option<Arc<Sub>> {
        self.sub
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if let Some(sub) = self
            .sub
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            self.hub.remove(&sub);
        }
    }
}

/// The `rmcp` request handler. The HTTP service makes one per session.
struct FerroskyMcp {
    shared: Arc<Shared>,
    session: Arc<SessionGuard>,
}

fn rmcp_tool(def: &ToolDef) -> Tool {
    let mut schema = def.input_schema.clone();
    if !def.read_only
        && let Some(Value::Object(properties)) = schema.get_mut("properties")
    {
        properties.insert(
            "confirm".into(),
            json!({
                "type": "boolean",
                "description": "Answer `true` to a request for confirmation when your client cannot ask its user. Clients that can ask their user are asked, and this is ignored."
            }),
        );
    }
    let mut tool = Tool::new(def.name.clone(), def.description.clone(), Arc::new(schema));
    tool.output_schema = def.output_schema.clone().map(Arc::new);
    tool.annotations = Some(
        ToolAnnotations::new()
            .read_only(def.read_only)
            .destructive(def.destructive)
            .idempotent(def.idempotent)
            .open_world(false),
    );
    let mut meta = Map::new();
    meta.insert("x-ferrosky-scope".into(), json!(def.scope.as_str()));
    meta.insert("x-ferrosky-toolset".into(), json!(def.toolset));
    tool.meta = Some(MetaObject(meta));
    tool
}

fn to_result(output: ToolOutput) -> CallToolResult {
    let mut content: Vec<ContentBlock> = output.text.into_iter().map(ContentBlock::text).collect();
    for (mime, bytes) in output.images {
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        content.push(ContentBlock::image(data, mime));
    }
    if output.is_error {
        return CallToolResult::error(content);
    }
    let mut result = CallToolResult::success(content);
    result.structured_content = output.structured;
    result
}

fn reply(output: ToolOutput) -> CallToolResponse {
    to_result(output).into()
}

/// A tool as found by name: a listed definition or a sequencer tool.
enum Found<'a> {
    Listed(&'a ToolDef),
    Seq(Arc<SeqSet>, usize),
}

/// The answer to a confirmation.
enum Gate {
    /// Run the call.
    Go,
    /// Answer the request with this instead.
    Reply(Box<CallToolResponse>),
}

fn confirm_request(message: &str) -> Result<ElicitRequestParams, ErrorData> {
    let schema = json!({
        "type": "object",
        "properties": {
            "confirm": {"type": "boolean", "title": "Confirm", "description": "Run the action"}
        },
        "required": ["confirm"]
    });
    let requested_schema: ElicitationSchema = serde_json::from_value(schema)
        .map_err(|e| ErrorData::internal_error(format!("confirmation schema: {e}"), None))?;
    Ok(ElicitRequestParams::FormElicitationParams {
        meta: None,
        message: message.to_owned(),
        requested_schema,
    })
}

fn declined(message: &str) -> Gate {
    Gate::Reply(Box::new(reply(refusal(
        403,
        "forbidden",
        CONFIRMATION_DECLINED_REASON,
        &format!("the action was not confirmed, nothing was changed: {message}"),
    ))))
}

fn accepted(action: &ElicitationAction, content: Option<&Value>) -> bool {
    *action == ElicitationAction::Accept
        && content
            .and_then(|c| c.get("confirm"))
            .and_then(Value::as_bool)
            != Some(false)
}

impl FerroskyMcp {
    fn caller_of(&self, context: &RequestContext<RoleServer>) -> Result<Caller, ErrorData> {
        if let Some(caller) = &self.shared.fixed {
            return Ok(caller.clone());
        }
        context
            .extensions
            .get::<http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<Caller>())
            .cloned()
            .ok_or_else(|| {
                ErrorData::invalid_request("the request carries no authenticated caller", None)
            })
    }

    async fn run(
        &self,
        caller: &Caller,
        operation_id: &str,
        args: &Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ErrorData> {
        let built = self.shared.built().await;
        let Some(op) = built.catalogue.operation(operation_id) else {
            return Ok(ToolOutput::error(format!(
                "unknown operation `{operation_id}`. Use list_operations to find one."
            )));
        };
        let prepared = match op.prepare(args) {
            Ok(prepared) => prepared,
            Err(error) => return Ok(ToolOutput::error(format!("invalid arguments: {error}"))),
        };
        let call = OperationCall {
            caller: caller.clone(),
            method: prepared.method,
            path_and_query: prepared.path_and_query,
            headers: prepared.headers,
            body: prepared.body,
        };
        tokio::select! {
            outcome = self.shared.backend.call(call) => Ok(from_outcome(&outcome)),
            () = cancel.cancelled() => Err(ErrorData::internal_error("the request was cancelled", None)),
        }
    }

    /// Is a sequence running? A daemon without the sequencer has nothing that could be.
    async fn sequence_runs(&self, caller: &Caller) -> bool {
        let built = self.shared.built().await;
        let runner = Runner {
            backend: self.shared.backend.as_ref(),
            catalogue: &built.catalogue,
            caller,
        };
        match runner.call("getSequencerState", &json!({}), None).await {
            Ok(outcome) => {
                serde_json::from_slice::<Value>(&outcome.body)
                    .ok()
                    .and_then(|state| {
                        state
                            .get("status")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .as_deref()
                    == Some("running")
            }
            Err(_) => false,
        }
    }

    /// What the call needs before it runs. Refused calls (scope, token) need nothing: they fail
    /// at once, and nobody should be asked about an action that is not going to happen.
    async fn need(&self, found: &Found<'_>, caller: &Caller, args: &Map<String, Value>) -> Need {
        let Found::Listed(def) = found else {
            return Need::No;
        };
        let built = self.shared.built().await;
        match def.target {
            ToolTarget::Spec(i) => {
                let spec = &crate::core_tools::specs()[i];
                let refused = !caller.scope.grants(spec.scope)
                    || (spec.needs_token && caller.kind == CallerKind::Tokenless);
                // `force` and `preempt` need admin: below it the daemon refuses at once.
                let override_refused = !caller.scope.grants(ferrosky_proto::Scope::Admin)
                    && ["force", "preempt"]
                        .iter()
                        .any(|k| args.get(*k).and_then(Value::as_bool) == Some(true));
                match spec.validate(args.clone()) {
                    Ok(valid) if !refused && !override_refused => confirm::for_tool(spec, &valid),
                    _ => Need::No,
                }
            }
            ToolTarget::Operation(i) => {
                let op = &built.catalogue.operations()[i];
                if caller.scope.grants(op.scope) {
                    confirm::for_operation(op, args)
                } else {
                    Need::No
                }
            }
            ToolTarget::CallOperation => {
                let inner = args
                    .get("arguments")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                match args
                    .get("operationId")
                    .and_then(Value::as_str)
                    .and_then(|id| built.catalogue.operation(id))
                {
                    Some(op) if caller.scope.grants(op.scope) => confirm::for_operation(op, &inner),
                    _ => Need::No,
                }
            }
            ToolTarget::ListOperations | ToolTarget::SequenceItem(_) => Need::No,
        }
    }

    /// Ask for the confirmation of `message` the way the client's protocol allows.
    async fn confirmation(
        &self,
        context: &RequestContext<RoleServer>,
        request: &CallToolRequestParams,
        flag: bool,
        message: &str,
    ) -> Result<Gate, ErrorData> {
        let can_ask = context
            .client_capabilities()
            .is_some_and(|caps| caps.elicitation.is_some());
        if !can_ask {
            // The client cannot ask its user: the agent repeats the call with `confirm: true`.
            return Ok(if flag {
                Gate::Go
            } else {
                Gate::Reply(Box::new(reply(refusal(
                    428,
                    "precondition-required",
                    CONFIRMATION_REQUIRED_REASON,
                    &format!(
                        "{message} This client cannot ask its user, so ask the user yourself and \
                         then repeat the call with `confirm: true`."
                    ),
                ))))
            });
        }
        let stateless = context
            .protocol_version()
            .is_some_and(|v| v.as_str() >= ProtocolVersion::V_2026_07_28.as_str());
        let state = format!("confirm:{}", request.name);
        if stateless {
            if request.request_state.as_deref() == Some(state.as_str())
                && let Some(answer) = request
                    .input_responses
                    .as_ref()
                    .and_then(|responses| responses.get("confirm"))
            {
                let action = match answer.get("action").and_then(Value::as_str) {
                    Some("accept") => ElicitationAction::Accept,
                    Some("cancel") => ElicitationAction::Cancel,
                    _ => ElicitationAction::Decline,
                };
                return Ok(if accepted(&action, answer.get("content")) {
                    Gate::Go
                } else {
                    declined(message)
                });
            }
            let mut asks = InputRequests::new();
            asks.insert(
                "confirm".to_owned(),
                InputRequest::Elicitation(ElicitRequest::new(confirm_request(message)?)),
            );
            let required = InputRequiredResult::new(Some(asks), Some(state));
            return Ok(Gate::Reply(Box::new(required.into())));
        }
        match context
            .peer
            .create_elicitation(confirm_request(message)?)
            .await
        {
            Ok(answer) if accepted(&answer.action, answer.content.as_ref()) => Ok(Gate::Go),
            Ok(_) => Ok(declined(message)),
            Err(error) => Ok(Gate::Reply(Box::new(reply(ToolOutput::error(format!(
                "the confirmation could not be asked ({error}); nothing was changed"
            )))))),
        }
    }

    async fn execute(
        &self,
        found: &Found<'_>,
        caller: &Caller,
        args: Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ErrorData> {
        let built = self.shared.built().await;
        let runner = Runner {
            backend: self.shared.backend.as_ref(),
            catalogue: &built.catalogue,
            caller,
        };
        let def = match found {
            Found::Seq(set, i) => {
                if !caller.scope.grants(ferrosky_proto::Scope::Control) {
                    return Ok(refusal(
                        403,
                        "forbidden",
                        "auth-scope-required",
                        "scope `control` is required to edit the sequence",
                    ));
                }
                return Ok(tokio::select! {
                    output = set.tools[*i].run(&runner, &args) => output,
                    () = cancel.cancelled() => {
                        return Err(ErrorData::internal_error("the request was cancelled", None));
                    }
                });
            }
            Found::Listed(def) => def,
        };
        Ok(match def.target {
            ToolTarget::ListOperations => {
                // One operation with its schemas: build them for this call only.
                let described = if args.contains_key("operationId") {
                    let backend = self.shared.backend.clone();
                    let scope = caller.scope;
                    let args = args.clone();
                    tokio::task::spawn_blocking(move || {
                        Catalogue::from_openapi(&backend.openapi()).list_operations(scope, &args)
                    })
                    .await
                    .map_err(|e| ErrorData::internal_error(e.to_string(), None))?
                } else {
                    built.catalogue.list_operations(caller.scope, &args)
                };
                match described {
                    Ok(value) => ToolOutput::json(value),
                    Err(error) => ToolOutput::error(error.message),
                }
            }
            ToolTarget::CallOperation => {
                let Some(id) = args.get("operationId").and_then(Value::as_str) else {
                    return Ok(ToolOutput::error("`operationId` is required"));
                };
                let inner = match args.get("arguments") {
                    None | Some(Value::Null) => Map::new(),
                    Some(Value::Object(map)) => map.clone(),
                    Some(_) => return Ok(ToolOutput::error("`arguments` must be an object")),
                };
                self.run(caller, id, &inner, cancel).await?
            }
            ToolTarget::Spec(i) => {
                let spec = &crate::core_tools::specs()[i];
                tokio::select! {
                    output = runner.run(spec, args) => output,
                    () = cancel.cancelled() => {
                        return Err(ErrorData::internal_error("the request was cancelled", None));
                    }
                }
            }
            ToolTarget::Operation(i) => {
                let id = built.catalogue.operations()[i].operation_id.clone();
                self.run(caller, &id, &args, cancel).await?
            }
            ToolTarget::SequenceItem(_) => ToolOutput::error("unknown tool"),
        })
    }
}

fn resource_of(def: &resources::StaticResource) -> Resource {
    Resource::new(def.uri, def.name)
        .with_description(def.description)
        .with_mime_type(def.mime)
}

fn template_of(def: &resources::ResourceTemplate) -> ResourceTemplate {
    ResourceTemplate::new(def.uri_template, def.name)
        .with_description(def.description)
        .with_mime_type(def.mime)
}

fn read_failure(uri: &str, error: &ReadError) -> ErrorData {
    let data = Some(json!({"uri": uri, "status": error.status}));
    match error.status {
        404 => ErrorData::resource_not_found(error.message.clone(), data),
        400..=499 => ErrorData::invalid_request(error.message.clone(), data),
        _ => ErrorData::internal_error(error.message.clone(), data),
    }
}

fn prompt_of(def: &crate::prompts::PromptDef) -> Prompt {
    let args: Vec<PromptArgument> = def
        .args
        .iter()
        .map(|a| {
            PromptArgument::new(a.name)
                .with_description(a.description)
                .with_required(a.required)
        })
        .collect();
    Prompt::new(
        def.name,
        Some(def.description),
        (!args.is_empty()).then_some(args),
    )
}

#[expect(
    clippy::unused_async_trait_impl,
    reason = "the handlers that need no await keep the trait's async signature"
)]
impl ServerHandler for FerroskyMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .enable_resources()
                .enable_resources_subscribe()
                .enable_prompts()
                .enable_logging()
                .build(),
        )
        .with_protocol_version(ProtocolVersion::LATEST)
        .with_server_info(Implementation::new("ferrosky", env!("CARGO_PKG_VERSION")))
        .with_instructions(
            "Ferrosky controls an astrophotography observatory. Start with `get_status`. A night \
             is `connect_equipment`, `open_observatory`, `find_targets`, `center_target`, `run_autofocus`, \
             `start_guiding`, `capture_image` and `secure_observatory`. What has no tool of its \
             own is found with `list_operations` and run with `call_operation`. If tools that \
             change something are missing, this connection may only read. Right ascension is in \
             hours, times are UTC. \
             Resources under `ferrosky://` show the status, the sequence, the newest image and \
             the session report. Actions that need a confirmation ask you or repeat with \
             `confirm: true`.",
        )
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        // A legacy session wants `tools/list_changed` and log notes without subscribing first.
        self.session.ensure(&context.peer);
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let caller = self.caller_of(&context)?;
        let mut tools: Vec<Tool> = self
            .shared
            .built()
            .await
            .tools
            .iter()
            .filter(|(def, _)| caller.scope.grants(def.scope))
            .map(|(_, tool)| tool.clone())
            .collect();
        if let Some(set) = self.shared.seq_set(&caller, false).await {
            tools.extend(
                set.defs
                    .iter()
                    .filter(|(def, _)| caller.scope.grants(def.scope))
                    .map(|(_, tool)| tool.clone()),
            );
        }
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let caller = self.caller_of(&context)?;
        let mut args = request.arguments.clone().unwrap_or_default();
        // `confirm` belongs to the protocol layer; the tools never see it.
        let flag = args.remove("confirm").and_then(|v| v.as_bool()) == Some(true);
        let name = request.name.as_ref();
        let built = self.shared.built().await;
        let found = if let Some((def, _)) = built.tools.iter().find(|(def, _)| def.name == name) {
            Found::Listed(def)
        } else if let Some(set) = self.shared.seq_set(&caller, false).await
            && let Some(i) = set.tools.iter().position(|t| t.name == name)
        {
            Found::Seq(set, i)
        } else {
            return Err(ErrorData::invalid_params(
                format!("unknown tool `{name}`"),
                None,
            ));
        };
        let need = match self.need(&found, &caller, &args).await {
            Need::WhileSequenceRuns(message) => {
                if self.sequence_runs(&caller).await {
                    Need::Always(message)
                } else {
                    Need::No
                }
            }
            other => other,
        };
        if let Need::Always(message) = need
            && let Gate::Reply(response) = self
                .confirmation(&context, &request, flag, &message)
                .await?
        {
            return Ok(*response);
        }
        let read_only = matches!(&found, Found::Listed(def) if def.read_only);
        let stop = CancellationToken::new();
        let follower = (!read_only)
            .then(|| context.meta.get_progress_token())
            .flatten()
            .map(|token| {
                progress::forward(
                    &self.shared.backend,
                    context.peer.clone(),
                    token,
                    stop.clone(),
                )
            });
        let output = self.execute(&found, &caller, args, &context.ct).await;
        stop.cancel();
        if let Some(follower) = follower {
            follower.abort();
        }
        Ok(reply(output?))
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(
            resources::STATIC.iter().map(resource_of).collect(),
        ))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        Ok(ListResourceTemplatesResult::with_all_items(
            resources::TEMPLATES.iter().map(template_of).collect(),
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let caller = self.caller_of(&context)?;
        let uri = request.uri;
        let Some(resolved) = resources::resolve(&uri) else {
            return Err(ErrorData::resource_not_found(
                format!("`{uri}` is not a resource of this server"),
                Some(json!({"uri": uri})),
            ));
        };
        let built = self.shared.built().await;
        let runner = Runner {
            backend: self.shared.backend.as_ref(),
            catalogue: &built.catalogue,
            caller: &caller,
        };
        let content = tokio::select! {
            read = resources::read(&runner, &resolved) => read.map_err(|e| read_failure(&uri, &e))?,
            () = context.ct.cancelled() => {
                return Err(ErrorData::internal_error("the request was cancelled", None));
            }
        };
        let contents = match content {
            Content::Text { mime, text } => ResourceContents::text(text, uri).with_mime_type(mime),
            Content::Blob { mime, bytes } => {
                let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                ResourceContents::blob(data, uri).with_mime_type(mime)
            }
        };
        Ok(ReadResourceResult::new(vec![contents]).into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        Ok(ListPromptsResult::with_all_items(
            PROMPTS.iter().map(prompt_of).collect(),
        ))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        let Some(prompt) = PROMPTS.iter().find(|p| p.name == request.name) else {
            return Err(ErrorData::invalid_params(
                format!("unknown prompt `{}`", request.name),
                None,
            ));
        };
        let args = request.arguments.unwrap_or_default();
        if let Some(missing) = prompt
            .args
            .iter()
            .find(|a| a.required && !args.contains_key(a.name))
        {
            return Err(ErrorData::invalid_params(
                format!("argument `{}` is required", missing.name),
                None,
            ));
        }
        let text = (prompt.text)(&args);
        Ok(
            GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                .with_description(prompt.description)
                .into(),
        )
    }

    async fn set_level(
        &self,
        request: SetLevelRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.session
            .ensure(&context.peer)
            .set_level(severity_of(request.level));
        Ok(())
    }

    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        if resources::resolve(&request.uri).is_none() {
            return Err(ErrorData::resource_not_found(
                format!("`{}` is not a resource of this server", request.uri),
                None,
            ));
        }
        self.session.ensure(&context.peer).subscribe(&request.uri);
        Ok(())
    }

    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        if let Some(sub) = self.session.current() {
            sub.unsubscribe(&request.uri);
        }
        Ok(())
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        let mut accepted = requested.clone();
        accepted.resources_list_changed = None;
        accepted.prompts_list_changed = None;
        accepted.resource_subscriptions = requested.resource_subscriptions.as_ref().map(|uris| {
            uris.iter()
                .filter(|uri| resources::resolve(uri).is_some())
                .cloned()
                .collect()
        });
        Some(accepted)
    }

    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        let sub = Sub::spawn(ListenDeliver(context.sink().clone()));
        for uri in context.accepted().resource_subscriptions.iter().flatten() {
            sub.subscribe(uri);
        }
        sub.set_tools(context.accepted().tools_list_changed == Some(true));
        self.shared.hub.add(sub.clone());
        context.cancelled().await;
        self.shared.hub.remove(&sub);
        Ok(())
    }
}

fn shared_of(
    backend: Arc<dyn Backend>,
    settings: &McpSettings,
    fixed: Option<Caller>,
) -> Arc<Shared> {
    let hub = Hub::new(
        backend.clone(),
        settings.update_interval,
        settings.cancel.clone(),
    );
    Arc::new(Shared {
        backend,
        toolsets: settings.toolsets.clone(),
        built: tokio::sync::OnceCell::new(),
        hub,
        seq: tokio::sync::Mutex::new(None),
        fixed,
    })
}

/// Why the stdio server stopped abnormally.
#[derive(Debug, thiserror::Error)]
pub enum StdioError {
    /// The client did not complete the handshake.
    #[error("MCP handshake failed: {0}")]
    Handshake(String),
    /// The server task failed.
    #[error("MCP server failed: {0}")]
    Join(String),
}

/// Serve MCP over the process's stdin and stdout until the client closes them, as `caller`.
///
/// Nothing else may write to stdout while this runs: it carries the JSON-RPC stream.
///
/// # Errors
///
/// [`StdioError`] when the handshake fails or the server task panics.
pub async fn serve_stdio(
    backend: Arc<dyn Backend>,
    settings: McpSettings,
    caller: Caller,
) -> Result<(), StdioError> {
    let (input, output) = rmcp::transport::stdio();
    serve_stream(input, output, backend, settings, caller).await
}

/// Like [`serve_stdio`], over any pair of streams.
///
/// # Errors
///
/// [`StdioError`] when the handshake fails or the server task panics.
pub async fn serve_stream(
    input: impl tokio::io::AsyncRead + Send + Unpin + 'static,
    output: impl tokio::io::AsyncWrite + Send + Unpin + 'static,
    backend: Arc<dyn Backend>,
    settings: McpSettings,
    caller: Caller,
) -> Result<(), StdioError> {
    let shared = shared_of(backend, &settings, Some(caller));
    let session = Arc::new(SessionGuard::new(shared.hub.clone()));
    let plugins = settings.cancel.child_token();
    let _end = plugins.clone().drop_guard();
    let follower = shared.clone();
    tokio::spawn(async move { follower.follow_plugins(plugins).await });
    let handler = FerroskyMcp { shared, session };
    let running = handler
        .serve_with_ct((input, output), settings.cancel.clone())
        .await
        .map_err(|e| StdioError::Handshake(e.to_string()))?;
    running
        .waiting()
        .await
        .map(|_| ())
        .map_err(|e| StdioError::Join(e.to_string()))
}

type HttpService = StreamableHttpService<FerroskyMcp, LocalSessionManager>;

/// Tower service for `/mcp`. Clone it freely.
#[derive(Clone)]
pub struct McpService {
    inner: HttpService,
    sessions: Arc<LocalSessionManager>,
    max_sessions: usize,
    shared: Arc<Shared>,
}

impl McpService {
    /// Build the service. It reads the `OpenAPI` document from `backend` once.
    #[must_use]
    pub fn new(backend: Arc<dyn Backend>, settings: McpSettings) -> Self {
        let shared = shared_of(backend, &settings, None);
        let factory_shared = shared.clone();
        let mut manager = LocalSessionManager::default();
        manager.session_config.keep_alive = Some(settings.session_idle);
        let sessions = Arc::new(manager);
        // Host and Origin checks belong to the daemon: it knows its own names and the operator's
        // allow-list, and it authenticates every request before this service sees it.
        let config = StreamableHttpServerConfig::default()
            .disable_allowed_hosts()
            .disable_allowed_origins()
            .with_cancellation_token(settings.cancel);
        let inner = StreamableHttpService::new(
            move || {
                Ok(FerroskyMcp {
                    shared: factory_shared.clone(),
                    session: Arc::new(SessionGuard::new(factory_shared.hub.clone())),
                })
            },
            sessions.clone(),
            config,
        );
        Self {
            inner,
            sessions,
            max_sessions: settings.max_sessions,
            shared,
        }
    }

    /// The item-type registry of the daemon changed (an extension registered a type): rebuild the
    /// `sequencer` toolset and send `tools/list_changed` to every client when its tools differ.
    /// Returns whether they did. Without the `sequencer` toolset this does nothing.
    pub async fn registry_changed(&self) -> bool {
        self.shared.registry_changed().await
    }

    /// Notifications dropped for clients that were too slow, since the start.
    #[must_use]
    pub fn dropped_notifications(&self) -> u64 {
        self.shared.hub.dropped()
    }

    /// Clients that receive notifications now.
    #[must_use]
    pub fn subscribers(&self) -> usize {
        self.shared.hub.subscribers()
    }

    /// Open sessions (protocol versions before `2026-07-28` only; later ones are stateless).
    pub async fn session_count(&self) -> usize {
        self.sessions.sessions.read().await.len()
    }

    /// Is this request one that may open a new session? A POST without a session id; from
    /// 2026-07-28 on there are no sessions, and those requests carry the version.
    fn may_open_session<B>(req: &Request<B>) -> bool {
        req.method() == http::Method::POST
            && !req.headers().contains_key("mcp-session-id")
            && req
                .headers()
                .get("mcp-protocol-version")
                .and_then(|v| v.to_str().ok())
                .is_none_or(|v| v < ProtocolVersion::V_2026_07_28.as_str())
    }
}

/// Read a small body to its end.
async fn discard<B: http_body::Body>(body: B) {
    let mut body = std::pin::pin!(body);
    let mut left = REFUSED_BODY;
    while left > 0
        && let Some(Ok(frame)) = body.frame().await
    {
        let read = frame.data_ref().map_or(0, bytes::Buf::remaining);
        left = left.saturating_sub(read);
    }
}

fn session_limit_response() -> Response<BoxBody<Bytes, Infallible>> {
    let body = json!({
        "type": "about:blank",
        "title": "Too many MCP sessions",
        "status": 503,
        "code": "unavailable",
        "detail": "the server holds the most MCP sessions it allows; close one or retry later",
        "reason": "mcp-session-limit",
    });
    let mut response = Response::new(Full::new(Bytes::from(body.to_string())).boxed());
    *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/problem+json"),
    );
    headers.insert(header::RETRY_AFTER, header::HeaderValue::from_static("5"));
    response
}

impl<B> Service<Request<B>> for McpService
where
    B: http_body::Body + Send + 'static,
    B::Error: Display,
    B::Data: Send + 'static,
{
    type Response = Response<BoxBody<Bytes, Infallible>>;
    type Error = Infallible;
    type Future = futures::future::BoxFuture<'static, Result<Self::Response, Infallible>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: Request<B>) -> Self::Future {
        let this = self.clone();
        Box::pin(async move {
            if Self::may_open_session(&req) && this.session_count().await >= this.max_sessions {
                // An unread request resets the connection, and the client never sees the answer.
                discard(req.into_body()).await;
                return Ok(session_limit_response());
            }
            Ok(this.inner.handle(req).await)
        })
    }
}
