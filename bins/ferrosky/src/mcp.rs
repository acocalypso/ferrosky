// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky mcp`: the MCP server over standard input and output, for agent clients that start a
//! program (Claude Desktop, Claude Code, VS Code). It talks to a running daemon through the
//! typed client, so a remote daemon works as well as the local one.
//!
//! Standard output carries the JSON-RPC stream and nothing else; every message for people goes to
//! standard error.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use bytes::Bytes;
use clap::{Args, Subcommand, ValueEnum};
use ferrosky_client::{Client, ClientError, StreamItem, Url};
use ferrosky_mcp::{
    Backend, Caller, CallerKind, McpEvent, McpSettings, OperationCall, OperationOutcome,
    serve_stdio,
};
use ferrosky_proto::platform::PrincipalKindDto;
use ferrosky_proto::{McpServerDto, Scope, TokenCreateRequest};
use futures::StreamExt as _;
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::daemon::{Daemon, block_on};
use crate::i18n::{Language, say};
use crate::tokens::TokenScope;

/// Longest a single operation may take: a job wait of 55 s plus the transfer.
const CALL_TIMEOUT: Duration = Duration::from_secs(90);
const SWITCHED_OFF: &str = "the access of AI programs is switched off: Settings > AI access (MCP), \
    or `ferrosky setup --mcp on`";
/// Stands for the token that the user puts in.
const PLACEHOLDER: &str = "<paste a token from `ferrosky token create`>";

#[derive(Args)]
pub(super) struct Mcp {
    #[command(subcommand)]
    command: Option<McpCommand>,
    /// Toolsets to offer, comma-separated: `core` (always), `operations`, `sequencer`. Without it
    /// the setting of the daemon counts.
    #[arg(long, value_delimiter = ',')]
    toolsets: Vec<String>,
    #[command(flatten)]
    daemon: Daemon,
}

#[derive(Subcommand)]
enum McpCommand {
    /// Print the configuration an MCP client needs to start this server.
    Config(ConfigArgs),
}

#[derive(Args)]
struct ConfigArgs {
    /// The client the snippet is for.
    #[arg(long, value_enum, default_value = "generic")]
    client: ClientKind,
    /// Toolsets to offer, comma-separated. Without it the setting of the daemon counts.
    #[arg(long, value_delimiter = ',')]
    toolsets: Vec<String>,
    /// Create a token with these rights for the client and put it into the configuration.
    #[arg(long, value_enum, value_name = "SCOPE")]
    new_token: Option<TokenScope>,
    #[command(flatten)]
    daemon: Daemon,
}

#[derive(Clone, Copy, ValueEnum)]
enum ClientKind {
    /// A plain `command`, `args` and `env` object.
    Generic,
    /// `claude_desktop_config.json` of Claude Desktop.
    Claude,
    /// The command that adds the server to Claude Code.
    ClaudeCode,
    /// `.vscode/mcp.json` of VS Code.
    Vscode,
}

/// How long an answer of the daemon about its MCP switch counts.
const SWITCH_AGE: Duration = Duration::from_secs(3);

/// The daemon seen through the typed client.
struct RemoteBackend {
    client: Client,
    openapi: Value,
    /// When the daemon last said whether AI programs may connect, and its answer.
    allowed: Mutex<(Instant, bool)>,
}

impl RemoteBackend {
    async fn connect(client: Client) -> anyhow::Result<Self> {
        let response = client
            .raw(reqwest::Method::GET, "/openapi.json", &[], None)
            .await
            .context("reading the OpenAPI document of the daemon")?;
        let openapi = serde_json::from_slice(&response.bytes().await?)
            .context("the OpenAPI document of the daemon is not JSON")?;
        Ok(Self {
            client,
            openapi,
            allowed: Mutex::new((Instant::now(), true)),
        })
    }

    /// The switch in the settings also counts for a program that is already connected.
    async fn allowed(&self) -> bool {
        let (asked, allowed) = *self.allowed.lock().await;
        if asked.elapsed() < SWITCH_AGE {
            return allowed;
        }
        let allowed = match self.client.mcp_server().await {
            Ok(state) => state.enabled,
            Err(_) => allowed,
        };
        *self.allowed.lock().await = (Instant::now(), allowed);
        allowed
    }
}

fn failure(status: u16, code: &str, detail: &str) -> OperationOutcome {
    let body = json!({
        "type": "about:blank", "status": status, "code": code, "detail": detail
    });
    OperationOutcome {
        status,
        content_type: Some("application/problem+json".to_owned()),
        headers: Vec::new(),
        body: body.to_string().into_bytes(),
    }
}

impl Backend for RemoteBackend {
    fn openapi(&self) -> Value {
        self.openapi.clone()
    }

    fn call(&self, call: OperationCall) -> BoxFuture<'_, OperationOutcome> {
        Box::pin(async move {
            if !self.allowed().await {
                return failure(403, "forbidden", SWITCHED_OFF);
            }
            let Ok(method) = reqwest::Method::from_bytes(call.method.as_bytes()) else {
                return failure(400, "bad-request", "unknown HTTP method");
            };
            let body = match &call.body {
                Some(value) => match serde_json::to_vec(value) {
                    Ok(bytes) => Some(("application/json", Bytes::from(bytes))),
                    Err(error) => return failure(400, "bad-request", &error.to_string()),
                },
                None => None,
            };
            match self
                .client
                .outcome(
                    method,
                    &call.path_and_query,
                    &call.headers,
                    body,
                    CALL_TIMEOUT,
                )
                .await
            {
                Ok(answer) => OperationOutcome {
                    status: answer.status,
                    content_type: answer.content_type,
                    headers: answer
                        .location
                        .map(|location| ("location".to_owned(), location))
                        .into_iter()
                        .collect(),
                    body: answer.body.to_vec(),
                },
                Err(error) => failure(
                    502,
                    "unavailable",
                    &format!("the daemon could not be reached: {error}"),
                ),
            }
        })
    }

    fn events(
        &self,
        topics: Vec<String>,
        resume_after: Option<u64>,
    ) -> BoxStream<'static, McpEvent> {
        let client = self.client.clone();
        stream::once(async move {
            let topics: Vec<&str> = topics.iter().map(String::as_str).collect();
            match client.events(&topics, resume_after).await {
                Ok(events) => events
                    .filter_map(|item| async move {
                        match item {
                            Ok(StreamItem::Event(frame)) => Some(McpEvent {
                                seq: frame.seq,
                                topic: frame.topic,
                                data: frame.data,
                            }),
                            _ => None,
                        }
                    })
                    .boxed(),
                Err(_) => stream::empty().boxed(),
            }
        })
        .flatten()
        .boxed()
    }
}

/// The MCP settings of the daemon. One that is too old to know them allows reading.
async fn daemon_settings(client: &Client) -> anyhow::Result<McpServerDto> {
    match client.mcp_server().await {
        Ok(state) => Ok(state),
        Err(ClientError::Problem(problem)) if problem.status == 404 => Ok(McpServerDto {
            available: true,
            enabled: true,
            tokenless_scope: Scope::Read,
            toolsets: Vec::new(),
        }),
        Err(error) => Err(error).context("asking the daemon whether AI programs may connect"),
    }
}

/// Who the MCP caller is: the identity the daemon applies to this client. Without a token the
/// scope is capped by the setting of the daemon, as on the HTTP endpoint.
async fn caller_of(client: &Client, has_token: bool, tokenless: Scope) -> anyhow::Result<Caller> {
    let principal = client
        .system_principal()
        .await
        .context("asking the daemon who this client is")?;
    let without_token = !has_token || principal.kind != PrincipalKindDto::Token;
    Ok(if without_token {
        Caller {
            name: principal.name,
            scope: principal.scope.min(tokenless),
            kind: CallerKind::Tokenless,
        }
    } else {
        Caller {
            name: principal.name,
            scope: principal.scope,
            kind: CallerKind::Token,
        }
    })
}

fn settings(toolsets: &[String]) -> McpSettings {
    let mut chosen = vec![ferrosky_mcp::TOOLSET_CORE.to_owned()];
    for set in toolsets {
        let set = set.trim();
        if !set.is_empty() && !chosen.iter().any(|c| c == set) {
            chosen.push(set.to_owned());
        }
    }
    McpSettings {
        toolsets: chosen,
        ..McpSettings::default()
    }
}

/// The program the client should start: this executable.
fn program() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.to_str().map(str::to_owned))
        .unwrap_or_else(|| "ferrosky".to_owned())
}

/// Whether the daemon runs on this computer, where a token is not necessary.
fn is_local(args: &ConfigArgs) -> bool {
    args.daemon.url.as_deref().is_none_or(|url| {
        url.parse::<Url>().is_ok_and(|url| match url.host_str() {
            Some("localhost" | "[::1]") => true,
            Some(host) => host.starts_with("127."),
            None => false,
        })
    })
}

/// The server entry the snippets share. A token of the caller is never printed, only one that was
/// created for this client.
fn entry(args: &ConfigArgs, token: Option<&str>) -> Value {
    let mut argv = vec!["mcp".to_owned()];
    if let Some(url) = &args.daemon.url {
        argv.push("--url".to_owned());
        argv.push(url.clone());
    } else if args.daemon.instance != "default" {
        argv.push("--instance".to_owned());
        argv.push(args.daemon.instance.clone());
    }
    if let Some(ca) = &args.daemon.ca {
        argv.push("--ca".to_owned());
        argv.push(ca.display().to_string());
    }
    if !args.toolsets.is_empty() {
        argv.push("--toolsets".to_owned());
        argv.push(args.toolsets.join(","));
    }
    let mut entry = json!({ "command": program(), "args": argv });
    if let Some(token) = token {
        entry["env"] = json!({ "FERROSKY_TOKEN": token });
    } else if !is_local(args) {
        entry["env"] = json!({ "FERROSKY_TOKEN": PLACEHOLDER });
    }
    entry
}

/// The command for Claude Code. Its arguments need no quotes except around paths.
fn claude_code(entry: &Value) -> String {
    let mut command = "claude mcp add ferrosky --scope user".to_owned();
    if let Some(token) = entry["env"]["FERROSKY_TOKEN"].as_str() {
        let _ = write!(command, " --env \"FERROSKY_TOKEN={token}\"");
    }
    let _ = write!(
        command,
        " -- \"{}\"",
        entry["command"].as_str().unwrap_or("ferrosky")
    );
    for argument in entry["args"].as_array().into_iter().flatten() {
        let argument = argument.as_str().unwrap_or_default();
        if argument.contains(' ') {
            let _ = write!(command, " \"{argument}\"");
        } else {
            let _ = write!(command, " {argument}");
        }
    }
    command
}

/// What to do with the snippet. It goes to standard error, so a redirected snippet stays clean.
fn next_step(client: ClientKind) -> String {
    let language = Language::detect();
    match client {
        ClientKind::Claude => say!(language, "cli-mcp-next-claude"),
        ClientKind::ClaudeCode => say!(language, "cli-mcp-next-claude-code"),
        ClientKind::Vscode => say!(language, "cli-mcp-next-vscode"),
        ClientKind::Generic => say!(language, "cli-mcp-next-generic"),
    }
}

/// Create the token of `--new-token`.
fn create_token(args: &ConfigArgs, scope: TokenScope) -> anyhow::Result<String> {
    let (client, url) = args.daemon.client()?;
    let program = args
        .client
        .to_possible_value()
        .map_or_else(String::new, |value| value.get_name().to_owned());
    let request = TokenCreateRequest {
        name: format!(
            "mcp-{program}-{}",
            jiff::ZonedDateTime::now().strftime("%Y%m%d-%H%M%S")
        ),
        scope: scope.into(),
        expires_in_days: None,
    };
    let created = block_on(async { Ok(client.create_token(&request).await?) })
        .with_context(|| format!("creating a token on {url}"))?;
    Ok(created.token)
}

fn config_snippet(args: &ConfigArgs, token: Option<&str>) -> String {
    let entry = entry(args, token);
    let document = match args.client {
        ClientKind::Generic => entry,
        ClientKind::Claude => json!({"mcpServers": {"ferrosky": entry}}),
        ClientKind::ClaudeCode => return claude_code(&entry),
        ClientKind::Vscode => {
            let mut server = entry;
            server["type"] = json!("stdio");
            json!({"servers": {"ferrosky": server}})
        }
    };
    serde_json::to_string_pretty(&document).unwrap_or_default()
}

pub(super) fn run(args: &Mcp) -> anyhow::Result<String> {
    if let Some(McpCommand::Config(config)) = &args.command {
        let token = config
            .new_token
            .map(|scope| create_token(config, scope))
            .transpose()?;
        eprintln!("{}\n", next_step(config.client));
        return Ok(config_snippet(config, token.as_deref()));
    }
    let (client, url) = args.daemon.client()?;
    let has_token = args
        .daemon
        .token
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty());
    block_on(async {
        let state = daemon_settings(&client)
            .await
            .with_context(|| format!("connecting to {url}"))?;
        if !state.enabled {
            bail!(SWITCHED_OFF);
        }
        let caller = caller_of(&client, has_token, state.tokenless_scope)
            .await
            .with_context(|| format!("connecting to {url}"))?;
        let toolsets = if args.toolsets.is_empty() {
            state
                .toolsets
                .iter()
                .map(|set| set.as_str().to_owned())
                .collect()
        } else {
            args.toolsets.clone()
        };
        eprintln!(
            "ferrosky mcp: {url} as `{}` (scope {})",
            caller.name,
            caller.scope.as_str()
        );
        let backend: Arc<dyn Backend> = Arc::new(RemoteBackend::connect(client).await?);
        serve_stdio(backend, settings(&toolsets), caller).await?;
        Ok(String::new())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(client: ClientKind, url: Option<&str>) -> ConfigArgs {
        ConfigArgs {
            client,
            toolsets: Vec::new(),
            new_token: None,
            daemon: Daemon {
                instance: "default".to_owned(),
                url: url.map(str::to_owned),
                token: Some("secret-token".to_owned()),
                ca: None,
            },
        }
    }

    #[test]
    fn snippets_have_the_shape_each_client_reads_and_never_the_token() {
        for (kind, root) in [
            (ClientKind::Generic, None),
            (ClientKind::Claude, Some("mcpServers")),
            (ClientKind::Vscode, Some("servers")),
        ] {
            let text = config_snippet(&config(kind, Some("http://pi:7420")), None);
            assert!(!text.contains("secret-token"), "{text}");
            let doc: Value = serde_json::from_str(&text).unwrap();
            let server = match root {
                Some(root) => &doc[root]["ferrosky"],
                None => &doc,
            };
            assert_eq!(server["args"][0], "mcp");
            assert_eq!(server["args"][2], "http://pi:7420");
            assert!(server["env"]["FERROSKY_TOKEN"].is_string());
        }
        let vscode: Value =
            serde_json::from_str(&config_snippet(&config(ClientKind::Vscode, None), None)).unwrap();
        assert_eq!(vscode["servers"]["ferrosky"]["type"], "stdio");
        // This computer needs no token.
        assert!(vscode["servers"]["ferrosky"]["env"].is_null());
        let local = config(ClientKind::Generic, Some("http://127.0.0.1:7420"));
        assert!(is_local(&local));
        assert!(config_snippet(&local, Some("fsk_new")).contains("fsk_new"));
        let command = config_snippet(
            &config(ClientKind::ClaudeCode, Some("http://pi:7420")),
            Some("fsk_new"),
        );
        assert!(command.starts_with("claude mcp add ferrosky --scope user --env"));
        assert!(command.contains("\"FERROSKY_TOKEN=fsk_new\" -- \""));
        assert!(
            command.ends_with("\" mcp --url http://pi:7420"),
            "{command}"
        );
    }

    #[test]
    fn toolsets_always_contain_core() {
        let s = settings(&["operations".to_owned(), "core".to_owned(), " ".to_owned()]);
        assert_eq!(s.toolsets, ["core", "operations"]);
    }
}
