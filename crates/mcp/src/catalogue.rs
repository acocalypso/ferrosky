// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Tool catalogue generated from the daemon's `OpenAPI` document.
//!
//! Every REST operation with a JSON (or no) request body becomes an [`Operation`]. The input
//! schema holds the path and query parameters as properties, the request body as `body` and, for
//! job operations, `waitS`. `$ref`s are rewritten to `#/$defs/...` and the referenced schemas are
//! copied into the tool's own `$defs`, so every schema stands alone. Nothing here imports `rmcp`.

use ferrosky_proto::Scope;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fmt::Write as _;

/// Toolset that is always on: `list_operations`, `call_operation` and the curated tools of
/// [`crate::core_tools`].
pub const TOOLSET_CORE: &str = "core";
/// Opt-in toolset with one `api_<operationId>` tool per operation.
pub const TOOLSET_OPERATIONS: &str = "operations";
/// Default `waitS` of a job operation.
pub const DEFAULT_WAIT_S: u64 = 30;
/// Largest accepted `waitS`.
pub const MAX_WAIT_S: u64 = 55;
/// JSON Schema dialect of the generated schemas.
pub const SCHEMA_DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

const SCHEMA_PREFIX: &str = "#/components/schemas/";
const PARAM_PREFIX: &str = "#/components/parameters/";
const METHODS: [&str; 5] = ["get", "put", "post", "delete", "patch"];
/// Operations that are never tools, with the reason (the coverage table's waiver text): the
/// WebSocket upgrade, the plugin administration (supply chain: an admin installs plugins, not an
/// agent), password and key handling and the proxy to plugin-defined routes.
pub const EXCLUDED_OPERATIONS: [(&str, &str); 21] = [
    ("loginWithPassword", ACCESS_PASSWORD),
    ("setAccessPassword", ACCESS_PASSWORD),
    ("setUpAccess", ACCESS_PASSWORD),
    ("accessInstance", INSTANCE_KEY),
    ("inviteGroupMember", INSTANCE_KEY),
    ("joinGroup", INSTANCE_KEY),
    (
        "eventStream",
        "WebSocket upgrade; MCP has resources and notifications instead",
    ),
    ("installPlugin", PLUGIN_ADMIN),
    ("updatePlugin", PLUGIN_ADMIN),
    ("rollbackPlugin", PLUGIN_ADMIN),
    ("removePlugin", PLUGIN_ADMIN),
    ("enablePlugin", PLUGIN_ADMIN),
    ("disablePlugin", PLUGIN_ADMIN),
    ("pluginApiGet", PLUGIN_PROXY),
    ("pluginApiPost", PLUGIN_PROXY),
    ("pluginApiPut", PLUGIN_PROXY),
    ("pluginApiPatch", PLUGIN_PROXY),
    ("pluginApiDelete", PLUGIN_PROXY),
    ("set_web_interface", WEB_SWITCH),
    ("set_mcp_server", MCP_SWITCH),
    ("install_update", UPDATE),
];
const ACCESS_PASSWORD: &str = "the access password is for people; an AI program must not handle it";
const INSTANCE_KEY: &str =
    "hands out or takes a key to an instance; an AI program must not handle it";
const UPDATE: &str =
    "replaces the program and restarts it: a person confirms an update; use REST or the app";
const MCP_SWITCH: &str =
    "decides what AI programs may do: only a person changes it; use REST or the app";
const WEB_SWITCH: &str =
    "opens the daemon to other devices on the network: a person decides; use REST or the app";
const PLUGIN_ADMIN: &str =
    "plugin administration (admin, supply chain): installed and managed by a person; use REST";
const PLUGIN_PROXY: &str =
    "a route the plugin defines; its body and answer are not described by the API; use REST";

/// Where a parameter travels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamIn {
    /// A `{name}` segment of the path.
    Path,
    /// A query-string member.
    Query,
}

/// One path or query parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    /// Parameter name.
    pub name: String,
    /// Location.
    pub location: ParamIn,
    /// Whether the call must supply it.
    pub required: bool,
}

/// One REST operation that can be called as a tool.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)] // Independent facts of one operation.
pub struct Operation {
    /// `operationId` of the document.
    pub operation_id: String,
    /// Upper-case HTTP method.
    pub method: String,
    /// Path template relative to `/api/v1`.
    pub path: String,
    /// Scope the daemon requires (`read` for public routes).
    pub scope: Scope,
    /// One-line summary.
    pub summary: String,
    /// Longer description.
    pub description: Option<String>,
    /// First tag.
    pub tag: Option<String>,
    /// Path and query parameters.
    pub params: Vec<Param>,
    /// The operation takes a JSON body.
    pub has_body: bool,
    /// The body is required.
    pub body_required: bool,
    /// Every member of the body is optional: a call without a body sends `{}`.
    pub body_may_be_empty: bool,
    /// The operation starts a job (`202` with a `Job`).
    pub job: bool,
    /// Input schema (a JSON Schema 2020-12 object schema).
    pub input_schema: Map<String, Value>,
    /// Output schema from the 2xx JSON body, when it is an object.
    pub output_schema: Option<Map<String, Value>>,
}

impl Operation {
    /// `GET` operations do not change anything.
    #[must_use]
    pub fn read_only(&self) -> bool {
        self.method == "GET"
    }

    /// Operations that delete or that stop the daemon, the sequence or the host.
    #[must_use]
    pub fn destructive(&self) -> bool {
        self.method == "DELETE"
            || (!self.read_only()
                && ["/shutdown", "/restart", "/reboot", "/stop", "/secure"]
                    .iter()
                    .any(|suffix| self.path.ends_with(suffix)))
    }

    /// Repeating the call with the same arguments changes nothing more.
    #[must_use]
    pub fn idempotent(&self) -> bool {
        matches!(self.method.as_str(), "GET" | "PUT" | "DELETE")
    }
}

/// Which handler runs a tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolTarget {
    /// `list_operations`.
    ListOperations,
    /// `call_operation`.
    CallOperation,
    /// One operation (index into [`Catalogue::operations`]).
    Operation(usize),
    /// A curated tool (index into [`crate::core_tools::specs`]).
    Spec(usize),
    /// A `seq_add_<kind>` tool of the `sequencer` toolset (index into the current item types).
    SequenceItem(usize),
}

/// A tool as the server lists it.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)] // Independent annotation hints.
pub struct ToolDef {
    /// Tool name.
    pub name: String,
    /// Description for the model.
    pub description: String,
    /// Input schema.
    pub input_schema: Map<String, Value>,
    /// Output schema.
    pub output_schema: Option<Map<String, Value>>,
    /// Scope needed to see the tool.
    pub scope: Scope,
    /// `readOnlyHint`.
    pub read_only: bool,
    /// `destructiveHint`.
    pub destructive: bool,
    /// `idempotentHint`.
    pub idempotent: bool,
    /// Toolset that contains the tool.
    pub toolset: &'static str,
    /// Handler.
    pub target: ToolTarget,
}

/// A call that is ready for the backend.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedCall {
    /// HTTP method.
    pub method: String,
    /// Path relative to `/api/v1` with the query string.
    pub path_and_query: String,
    /// Extra headers (`Prefer: wait=N`).
    pub headers: Vec<(String, String)>,
    /// JSON body.
    pub body: Option<Value>,
}

/// The arguments of a call do not match the operation.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ArgumentError {
    /// What is wrong.
    pub message: String,
}

fn bad(message: impl Into<String>) -> ArgumentError {
    ArgumentError {
        message: message.into(),
    }
}

/// All operations of one `OpenAPI` document.
#[derive(Clone, Debug, Default)]
pub struct Catalogue {
    operations: Vec<Operation>,
    index: HashMap<String, usize>,
    problems: Vec<String>,
}

impl Catalogue {
    /// Build the catalogue from an `OpenAPI` 3.1 document.
    #[must_use]
    pub fn from_openapi(doc: &Value) -> Self {
        Self::build(doc, true)
    }

    /// Like [`Self::from_openapi`], but the operations carry no schemas. That is all `core`
    /// needs, and a daemon that serves a few sessions should not hold hundreds of them.
    #[must_use]
    pub fn lean_from_openapi(doc: &Value) -> Self {
        Self::build(doc, false)
    }

    fn build(doc: &Value, keep_schemas: bool) -> Self {
        let mut me = Self::default();
        let empty = Map::new();
        let schemas = doc
            .pointer("/components/schemas")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let Some(paths) = doc.get("paths").and_then(Value::as_object) else {
            me.problems.push("document has no paths".to_owned());
            return me;
        };
        let mut seen = std::collections::HashSet::new();
        for (path, item) in paths {
            for method in METHODS {
                let Some(op) = item.get(method) else { continue };
                match build_operation(doc, schemas, path, item, method, op) {
                    Ok(Some(mut op)) => {
                        if !keep_schemas {
                            op.input_schema = Map::new();
                            op.output_schema = None;
                        }
                        if seen.insert(op.operation_id.clone()) {
                            me.operations.push(op);
                        } else {
                            me.problems
                                .push(format!("operationId {} repeats", op.operation_id));
                        }
                    }
                    Ok(None) => {}
                    Err(mut problems) => me.problems.append(&mut problems),
                }
            }
        }
        me.operations
            .sort_by(|a, b| a.operation_id.cmp(&b.operation_id));
        me.index = me
            .operations
            .iter()
            .enumerate()
            .map(|(i, op)| (op.operation_id.clone(), i))
            .collect();
        me
    }

    /// Operations sorted by `operationId`.
    #[must_use]
    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    /// One operation by `operationId`.
    #[must_use]
    pub fn operation(&self, operation_id: &str) -> Option<&Operation> {
        self.index.get(operation_id).map(|i| &self.operations[*i])
    }

    /// Defects found while generating (dangling references, name clashes). Empty for a sound
    /// document.
    #[must_use]
    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    /// The tools of the enabled toolsets. `core` is always included.
    #[must_use]
    pub fn tools(&self, toolsets: &[String]) -> Vec<ToolDef> {
        let mut tools = vec![list_operations_tool(), call_operation_tool()];
        for (i, spec) in crate::core_tools::specs().iter().enumerate() {
            tools.push(ToolDef {
                name: spec.name.to_owned(),
                description: spec.description.to_owned(),
                input_schema: spec.input_schema(),
                output_schema: None,
                scope: spec.scope,
                read_only: spec.read_only,
                destructive: spec.destructive,
                idempotent: spec.idempotent,
                toolset: TOOLSET_CORE,
                target: ToolTarget::Spec(i),
            });
        }
        if toolsets.iter().any(|t| t == TOOLSET_OPERATIONS) {
            for (i, op) in self.operations.iter().enumerate() {
                tools.push(ToolDef {
                    name: format!("api_{}", op.operation_id),
                    description: describe(op),
                    input_schema: op.input_schema.clone(),
                    output_schema: op.output_schema.clone(),
                    scope: op.scope,
                    read_only: op.read_only(),
                    destructive: op.destructive(),
                    idempotent: op.idempotent(),
                    toolset: TOOLSET_OPERATIONS,
                    target: ToolTarget::Operation(i),
                });
            }
        }
        tools
    }

    /// Answer `list_operations` for a caller with `scope`. Operations above the scope are
    /// hidden.
    pub fn list_operations(
        &self,
        scope: Scope,
        args: &Map<String, Value>,
    ) -> Result<Value, ArgumentError> {
        if let Some(id) = args.get("operationId").and_then(Value::as_str) {
            let op = self
                .operation(id)
                .filter(|op| scope.grants(op.scope))
                .ok_or_else(|| bad(format!("unknown operation `{id}`")))?;
            let mut value = summarize(op);
            value["description"] = op.description.clone().map_or(Value::Null, Value::String);
            value["inputSchema"] = Value::Object(op.input_schema.clone());
            value["outputSchema"] = op.output_schema.clone().map_or(Value::Null, Value::Object);
            return Ok(value);
        }
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::to_lowercase);
        let tag = args
            .get("tag")
            .and_then(Value::as_str)
            .map(str::to_lowercase);
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(100, |n| n.clamp(1, 500)) as usize;
        let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let (matching, hidden): (Vec<&Operation>, Vec<&Operation>) = self
            .operations
            .iter()
            .filter(|op| query.as_ref().is_none_or(|query| matches(op, query)))
            .filter(|op| {
                tag.as_ref()
                    .is_none_or(|t| op.tag.as_ref().is_some_and(|x| x.to_lowercase() == *t))
            })
            .partition(|op| scope.grants(op.scope));
        let total = matching.len();
        let operations: Vec<Value> = matching
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(summarize)
            .collect();
        let mut answer = json!({ "total": total, "offset": offset, "operations": operations });
        if !hidden.is_empty() {
            answer["notAllowed"] = json!(format!(
                "{} more match but need more rights than this connection has (`{}`). A person \
                 gives them in Ferrosky under AI access (MCP) or with another token.",
                hidden.len(),
                scope.as_str()
            ));
        }
        Ok(answer)
    }
}

/// Whether `{}` is a valid value: an object schema without required members.
fn accepts_empty_object(schema: &Value, schemas: &Map<String, Value>) -> bool {
    let schema = schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|reference| schemas.get(reference.rsplit('/').next()?))
        .unwrap_or(schema);
    schema.get("type").and_then(Value::as_str) == Some("object")
        && schema
            .get("required")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
}

/// Every word of `query` appears in the id, the texts, the path or the tag.
fn matches(op: &Operation, query: &str) -> bool {
    let text = [
        &op.operation_id,
        &op.summary,
        &op.path,
        op.description.as_ref().unwrap_or(&op.path),
        op.tag.as_ref().unwrap_or(&op.path),
    ]
    .map(|part| part.to_lowercase());
    query
        .split_whitespace()
        .all(|word| text.iter().any(|part| part.contains(word)))
}

fn summarize(op: &Operation) -> Value {
    json!({
        "operationId": op.operation_id,
        "method": op.method,
        "path": op.path,
        "scope": op.scope.as_str(),
        "summary": op.summary,
        "tag": op.tag,
        "readOnly": op.read_only(),
        "destructive": op.destructive(),
        "job": op.job,
    })
}

fn describe(op: &Operation) -> String {
    let mut text = if op.summary.is_empty() {
        op.operation_id.clone()
    } else {
        op.summary.clone()
    };
    if let Some(description) = op.description.as_deref().filter(|d| *d != text) {
        text.push_str("\n\n");
        text.push_str(description);
    }
    let _ = write!(
        text,
        "\n\n`{} /api/v1{}`. Needs scope `{}`.",
        op.method,
        op.path,
        op.scope.as_str()
    );
    if op.job {
        let _ = write!(
            text,
            " Starts a job. Waits up to `waitS` seconds (default {DEFAULT_WAIT_S}, at most \
             {MAX_WAIT_S}) and returns the job, running or finished."
        );
    }
    text
}

fn object_schema(properties: Value, required: &[&str]) -> Map<String, Value> {
    let mut schema = Map::new();
    schema.insert("$schema".into(), json!(SCHEMA_DIALECT));
    schema.insert("type".into(), json!("object"));
    schema.insert("properties".into(), properties);
    if !required.is_empty() {
        schema.insert("required".into(), json!(required));
    }
    schema
}

fn list_operations_tool() -> ToolDef {
    ToolDef {
        name: "list_operations".to_owned(),
        description: "List the Ferrosky operations you may call. Filter with `query` (every word \
            appears in the id, texts, path or tag) or `tag`. Pass `operationId` to get one operation with its input and \
            output schemas. Call an operation with `call_operation`."
            .to_owned(),
        input_schema: object_schema(
            json!({
                "query": {"type": "string", "description": "Words to find, for example `dome shutter`. Case does not matter."},
                "tag": {"type": "string", "description": "Only operations of this tag."},
                "operationId": {"type": "string", "description": "Describe this operation, with its schemas."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 500, "default": 100},
                "offset": {"type": "integer", "minimum": 0, "default": 0}
            }),
            &[],
        ),
        output_schema: None,
        scope: Scope::Read,
        read_only: true,
        destructive: false,
        idempotent: true,
        toolset: TOOLSET_CORE,
        target: ToolTarget::ListOperations,
    }
}

fn call_operation_tool() -> ToolDef {
    ToolDef {
        name: "call_operation".to_owned(),
        description: format!(
            "Call any Ferrosky operation by `operationId`. `arguments` holds the path and query \
            parameters, `body` for the request body and, for job operations, `waitS` (default \
            {DEFAULT_WAIT_S}, at most {MAX_WAIT_S}). Find operations and their schemas with \
            `list_operations`. The daemon checks your scope; a refused call returns an error \
            result with the reason."
        ),
        input_schema: object_schema(
            json!({
                "operationId": {"type": "string", "description": "Operation to call."},
                "arguments": {"type": "object", "description": "Arguments of the operation: its parameters, `body` and `waitS`."}
            }),
            &["operationId"],
        ),
        output_schema: None,
        // The called operation sets the real requirement; the daemon enforces it.
        scope: Scope::Read,
        read_only: false,
        destructive: true,
        idempotent: false,
        toolset: TOOLSET_CORE,
        target: ToolTarget::CallOperation,
    }
}

impl Operation {
    /// Turn tool arguments into a request.
    pub fn prepare(&self, args: &Map<String, Value>) -> Result<PreparedCall, ArgumentError> {
        for key in args.keys() {
            let known = key == "waitS"
                || (key == "body" && self.has_body)
                || self.params.iter().any(|p| &p.name == key);
            if !known {
                return Err(bad(format!(
                    "unknown argument `{key}` for operation `{}`",
                    self.operation_id
                )));
            }
        }
        let mut path = self.path.clone();
        let mut query = Vec::new();
        for param in &self.params {
            let value = args.get(&param.name).filter(|v| !v.is_null());
            let Some(value) = value else {
                if param.required {
                    return Err(bad(format!("argument `{}` is required", param.name)));
                }
                continue;
            };
            match param.location {
                ParamIn::Path => {
                    let text = scalar(&param.name, value)?;
                    path = path.replace(&format!("{{{}}}", param.name), &encode(&text));
                }
                ParamIn::Query => {
                    let items: Vec<&Value> = match value {
                        Value::Array(items) => items.iter().collect(),
                        other => vec![other],
                    };
                    for item in items {
                        query.push(format!(
                            "{}={}",
                            encode(&param.name),
                            encode(&scalar(&param.name, item)?)
                        ));
                    }
                }
            }
        }
        let body = args
            .get("body")
            .filter(|v| !v.is_null())
            .cloned()
            .or_else(|| (self.body_required && self.body_may_be_empty).then(|| json!({})));
        if self.body_required && body.is_none() {
            return Err(bad("argument `body` is required"));
        }
        let mut headers = Vec::new();
        if self.job {
            let wait = match args.get("waitS").filter(|v| !v.is_null()) {
                None => DEFAULT_WAIT_S,
                Some(v) => v
                    .as_u64()
                    .ok_or_else(|| bad("`waitS` must be a non-negative integer"))?
                    .min(MAX_WAIT_S),
            };
            if wait > 0 {
                headers.push(("prefer".to_owned(), format!("wait={wait}")));
            }
        }
        let path_and_query = if query.is_empty() {
            path
        } else {
            format!("{path}?{}", query.join("&"))
        };
        Ok(PreparedCall {
            method: self.method.clone(),
            path_and_query,
            headers,
            body,
        })
    }
}

fn scalar(name: &str, value: &Value) -> Result<String, ArgumentError> {
    match value {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        _ => Err(bad(format!(
            "argument `{name}` must be a string, number or boolean"
        ))),
    }
}

/// Percent-encode everything but the RFC 3986 unreserved characters.
fn encode(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn resolve_param<'a>(doc: &'a Value, param: &'a Value) -> Option<&'a Value> {
    match param.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            let name = reference.strip_prefix(PARAM_PREFIX)?;
            doc.pointer("/components/parameters")?.get(name)
        }
        None => Some(param),
    }
}

fn is_json(content_type: &str) -> bool {
    content_type == "application/json" || content_type.ends_with("+json")
}

fn json_schema(content: Option<&Value>) -> Option<&Value> {
    content?
        .as_object()?
        .iter()
        .find(|(ct, _)| is_json(ct))
        .and_then(|(_, media)| media.get("schema"))
}

// One pass over an operation keeps parameters, body and responses next to each other.
#[allow(clippy::too_many_lines)]
fn build_operation(
    doc: &Value,
    schemas: &Map<String, Value>,
    path: &str,
    item: &Value,
    method: &str,
    op: &Value,
) -> Result<Option<Operation>, Vec<String>> {
    let Some(id) = op.get("operationId").and_then(Value::as_str) else {
        return Err(vec![format!("{method} {path} has no operationId")]);
    };
    if EXCLUDED_OPERATIONS.iter().any(|(x, _)| *x == id) {
        return Ok(None);
    }
    // A request body that is not JSON (uploads, raw bytes) cannot be given as tool arguments.
    let body = op.get("requestBody");
    let body_schema = body.and_then(|b| json_schema(b.get("content")));
    if body.is_some() && body_schema.is_none() {
        return Ok(None);
    }
    let scope = op
        .get("x-ferrosky-scope")
        .and_then(Value::as_str)
        .and_then(Scope::parse)
        .unwrap_or(Scope::Read);

    let mut defs = Map::new();
    let mut problems = Vec::new();
    let mut properties = Map::new();
    let mut required: Vec<String> = Vec::new();
    let mut params = Vec::new();
    let path_level = item.get("parameters").and_then(Value::as_array);
    let op_level = op.get("parameters").and_then(Value::as_array);
    for raw in path_level.into_iter().chain(op_level).flatten() {
        let Some(param) = resolve_param(doc, raw) else {
            problems.push(format!("{id}: unresolved parameter reference"));
            continue;
        };
        let (Some(name), Some(location)) = (
            param.get("name").and_then(Value::as_str),
            param.get("in").and_then(Value::as_str),
        ) else {
            continue;
        };
        let location = match location {
            "path" => ParamIn::Path,
            "query" => ParamIn::Query,
            _ => continue,
        };
        if name == "body" || name == "waitS" {
            problems.push(format!(
                "{id}: parameter `{name}` clashes with a tool argument"
            ));
            continue;
        }
        let is_required = location == ParamIn::Path
            || param
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let mut schema = param.get("schema").cloned().unwrap_or_else(|| json!({}));
        localize(&mut schema, schemas, &mut defs, &mut problems, id);
        if let (Some(description), Some(map)) = (
            param.get("description").and_then(Value::as_str),
            schema.as_object_mut(),
        ) {
            map.entry("description")
                .or_insert_with(|| json!(description));
        }
        properties.insert(name.to_owned(), schema);
        if is_required {
            required.push(name.to_owned());
        }
        params.push(Param {
            name: name.to_owned(),
            location,
            required: is_required,
        });
    }
    let body_required = body
        .and_then(|b| b.get("required"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut body_may_be_empty = false;
    if let Some(schema) = body_schema {
        body_may_be_empty = accepts_empty_object(schema, schemas);
        let mut schema = schema.clone();
        localize(&mut schema, schemas, &mut defs, &mut problems, id);
        properties.insert("body".to_owned(), schema);
        if body_required && !body_may_be_empty {
            required.push("body".to_owned());
        }
    }

    let responses = op.get("responses").and_then(Value::as_object);
    let ok_schemas: Vec<&Value> = responses
        .into_iter()
        .flatten()
        .filter(|(code, _)| code.starts_with('2'))
        .filter_map(|(_, response)| json_schema(response.get("content")))
        .collect();
    let job = responses
        .and_then(|r| r.get("202"))
        .and_then(|r| json_schema(r.get("content")))
        .and_then(|s| s.get("$ref"))
        .and_then(Value::as_str)
        .is_some_and(|r| r.ends_with("/Job"));
    if job {
        properties.insert(
            "waitS".to_owned(),
            json!({
                "type": "integer",
                "minimum": 0,
                "maximum": MAX_WAIT_S,
                "default": DEFAULT_WAIT_S,
                "description": "Seconds to wait for the job to finish. The job keeps running after this; poll it with getJob."
            }),
        );
    }
    let mut input = object_schema(Value::Object(properties), &[]);
    if !required.is_empty() {
        input.insert("required".into(), json!(required));
    }
    if !defs.is_empty() {
        input.insert("$defs".into(), Value::Object(defs));
    }
    let output_schema = output_schema(&ok_schemas, schemas, &mut problems, id);
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(Some(Operation {
        operation_id: id.to_owned(),
        method: method.to_uppercase(),
        path: path.to_owned(),
        scope,
        summary: op
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        description: op
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned),
        tag: op
            .pointer("/tags/0")
            .and_then(Value::as_str)
            .map(str::to_owned),
        params,
        has_body: body_schema.is_some(),
        body_required,
        body_may_be_empty,
        job,
        input_schema: input,
        output_schema,
    }))
}

/// Output schema of the 2xx JSON bodies, or `None` when they are not one object.
fn output_schema(
    ok: &[&Value],
    schemas: &Map<String, Value>,
    problems: &mut Vec<String>,
    id: &str,
) -> Option<Map<String, Value>> {
    let mut defs = Map::new();
    let mut distinct: Vec<Value> = Vec::new();
    for schema in ok {
        let mut schema = (*schema).clone();
        localize(&mut schema, schemas, &mut defs, problems, id);
        if !distinct.contains(&schema) {
            distinct.push(schema);
        }
    }
    let [Value::Object(schema)] = distinct.as_slice() else {
        return None;
    };
    if !is_object_schema(schema, &defs) {
        return None;
    }
    // Clients that negotiated a protocol before 2026-07-28 drop an output schema whose root
    // is not a plain `type: object`, so a `$ref` root is replaced by the schema it names.
    let root = schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|reference| reference.strip_prefix("#/$defs/"))
        .and_then(|name| defs.get(name))
        .and_then(Value::as_object)
        .unwrap_or(schema);
    let mut out = Map::new();
    out.insert("$schema".into(), json!(SCHEMA_DIALECT));
    out.extend(root.clone());
    out.entry("type").or_insert_with(|| json!("object"));
    if !defs.is_empty() {
        out.insert("$defs".into(), Value::Object(defs));
    }
    Some(out)
}

fn is_object_schema(schema: &Map<String, Value>, defs: &Map<String, Value>) -> bool {
    let resolved = schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|reference| reference.strip_prefix("#/$defs/"))
        .and_then(|name| defs.get(name))
        .and_then(Value::as_object)
        .unwrap_or(schema);
    match resolved.get("type") {
        Some(Value::String(t)) => t == "object",
        Some(Value::Array(types)) => {
            types.iter().any(|t| t == "object") && !types.iter().any(|t| t == "null")
        }
        _ => resolved.contains_key("properties"),
    }
}

/// Rewrite `#/components/schemas/X` to `#/$defs/X` and copy every reachable schema into `defs`.
fn localize(
    value: &mut Value,
    schemas: &Map<String, Value>,
    defs: &mut Map<String, Value>,
    problems: &mut Vec<String>,
    id: &str,
) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get_mut("$ref") {
                if let Some(name) = reference.strip_prefix(SCHEMA_PREFIX) {
                    let name = name.to_owned();
                    *reference = format!("#/$defs/{name}");
                    if !defs.contains_key(&name) {
                        // Reserve the slot first: schemas may refer to themselves.
                        defs.insert(name.clone(), Value::Null);
                        if let Some(schema) = schemas.get(&name) {
                            let mut schema = schema.clone();
                            localize(&mut schema, schemas, defs, problems, id);
                            defs.insert(name, schema);
                        } else {
                            problems.push(format!("{id}: dangling reference to schema `{name}`"));
                            defs.insert(name, json!({}));
                        }
                    }
                } else if !reference.starts_with('#') {
                    problems.push(format!("{id}: external reference `{reference}`"));
                }
            }
            for child in map.values_mut() {
                localize(child, schemas, defs, problems, id);
            }
        }
        Value::Array(items) => {
            for child in items {
                localize(child, schemas, defs, problems, id);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Value {
        json!({
            "openapi": "3.1.0",
            "paths": {
                "/things/{id}": {
                    "get": {
                        "operationId": "getThing",
                        "summary": "Get a thing",
                        "tags": ["Things"],
                        "x-ferrosky-scope": "read",
                        "parameters": [
                            {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}},
                            {"name": "verbose", "in": "query", "schema": {"type": "boolean"}},
                            {"name": "Prefer", "in": "header", "schema": {"type": "string"}}
                        ],
                        "responses": {"200": {"description": "ok", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Thing"}}}}}
                    }
                },
                "/jobs/start": {
                    "post": {
                        "operationId": "startJob",
                        "x-ferrosky-scope": "control",
                        "requestBody": {"required": true, "content": {"application/json": {"schema": {"$ref": "#/components/schemas/StartBody"}}}},
                        "responses": {
                            "200": {"description": "done", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Job"}}}},
                            "202": {"description": "accepted", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Job"}}}}
                        }
                    }
                },
                "/upload": {"post": {"operationId": "upload", "requestBody": {"content": {"application/octet-stream": {"schema": {"type": "string"}}}}, "responses": {"200": {"description": "ok"}}}},
                "/ws": {"get": {"operationId": "eventStream", "responses": {"101": {"description": "ws"}}}}
            },
            "components": {"schemas": {
                "Thing": {"type": "object", "properties": {"name": {"type": "string"}, "next": {"$ref": "#/components/schemas/Thing"}}},
                "StartBody": {"type": "object", "properties": {"n": {"type": "integer"}}, "required": ["n"]},
                "Job": {"type": "object", "properties": {"id": {"type": "string"}}}
            }}
        })
    }

    #[test]
    fn builds_operations_and_skips_websocket_and_uploads() {
        let cat = Catalogue::from_openapi(&doc());
        assert!(cat.problems().is_empty(), "{:?}", cat.problems());
        let ids: Vec<_> = cat
            .operations()
            .iter()
            .map(|o| o.operation_id.as_str())
            .collect();
        assert_eq!(ids, ["getThing", "startJob"]);
        let get = cat.operation("getThing").unwrap();
        assert!(get.read_only() && !get.job);
        assert_eq!(get.input_schema["required"], json!(["id"]));
        assert!(get.input_schema["properties"].get("Prefer").is_none());
        assert!(get.input_schema.get("$defs").is_none());
        let output = get.output_schema.as_ref().unwrap();
        assert_eq!(output["type"], "object");
        assert!(output.get("$ref").is_none());
        assert_eq!(
            output["$defs"]["Thing"]["properties"]["next"]["$ref"],
            "#/$defs/Thing"
        );
        let start = cat.operation("startJob").unwrap();
        assert!(start.job);
        assert_eq!(start.input_schema["properties"]["waitS"]["default"], 30);
        assert_eq!(start.input_schema["required"], json!(["body"]));
        assert_eq!(start.input_schema["$defs"]["StartBody"]["type"], "object");
    }

    #[test]
    fn prepares_calls() {
        let cat = Catalogue::from_openapi(&doc());
        let get = cat.operation("getThing").unwrap();
        let args = json!({"id": "a b/c", "verbose": true});
        let call = get.prepare(args.as_object().unwrap()).unwrap();
        assert_eq!(call.path_and_query, "/things/a%20b%2Fc?verbose=true");
        assert_eq!(call.headers.len(), 0);
        assert!(get.prepare(&Map::new()).is_err());
        let unknown = json!({"id": "x", "nope": 1});
        assert!(get.prepare(unknown.as_object().unwrap()).is_err());

        let start = cat.operation("startJob").unwrap();
        let call = start
            .prepare(json!({"body": {"n": 1}}).as_object().unwrap())
            .unwrap();
        assert_eq!(call.headers, [("prefer".to_owned(), "wait=30".to_owned())]);
        let call = start
            .prepare(json!({"body": {"n": 1}, "waitS": 600}).as_object().unwrap())
            .unwrap();
        assert_eq!(call.headers, [("prefer".to_owned(), "wait=55".to_owned())]);
        let call = start
            .prepare(json!({"body": {"n": 1}, "waitS": 0}).as_object().unwrap())
            .unwrap();
        assert_eq!(call.headers.len(), 0);
    }

    #[test]
    fn toolsets_and_scope_listing() {
        let cat = Catalogue::from_openapi(&doc());
        let core = cat.tools(&["core".to_owned()]);
        assert_eq!(core.len(), 2 + crate::core_tools::specs().len());
        let all = cat.tools(&["core".to_owned(), "operations".to_owned()]);
        assert!(
            all.iter()
                .any(|t| t.name == "api_startJob" && t.scope == Scope::Control)
        );
        let read = cat.list_operations(Scope::Read, &Map::new()).unwrap();
        assert_eq!(read["total"], 1);
        assert!(read["notAllowed"].as_str().unwrap().starts_with("1 more"));
        let control = cat.list_operations(Scope::Control, &Map::new()).unwrap();
        assert_eq!(control["total"], 2);
        let one = json!({"operationId": "getThing"});
        let detail = cat
            .list_operations(Scope::Read, one.as_object().unwrap())
            .unwrap();
        assert!(detail["inputSchema"].is_object());
        let hidden = json!({"operationId": "startJob"});
        assert!(
            cat.list_operations(Scope::Read, hidden.as_object().unwrap())
                .is_err()
        );
    }
}
