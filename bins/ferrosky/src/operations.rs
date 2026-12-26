// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky api`: every public operation of the daemon, read from its own `OpenAPI` document.

use std::fmt::Write as _;
use std::io::{IsTerminal as _, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail, ensure};
use clap::{Args, Subcommand};
use ferrosky_client::Client;
use ferrosky_proto::{Job, JobState};
use serde_json::{Map, Value, json};

use crate::daemon::{Daemon, block_on, follow, state_word, succeeded};
use crate::i18n::Language;

const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

#[derive(Subcommand)]
pub(super) enum ApiCommand {
    /// List the operations of the daemon, with the scope each one needs.
    List {
        /// Show only operations whose name, path or summary contains this text.
        filter: Option<String>,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Show the parameters and the request body of an operation.
    Show {
        /// Operation name from `ferrosky api list`.
        operation: String,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Run an operation and print its answer.
    Call(Call),
}

/// Example: `ferrosky api call start-capture exposureS=5 filter=Ha`.
#[derive(Args)]
pub(super) struct Call {
    /// Operation name from `ferrosky api list`.
    operation: String,
    /// Parameters and fields of the request body. `a.b=1` sets a nested field; a value that is
    /// valid JSON is sent as such, unless the field is a text.
    #[arg(value_name = "NAME=VALUE")]
    values: Vec<String>,
    /// Request body: JSON text, `@file`, or `-` for standard input.
    #[arg(long)]
    data: Option<String>,
    /// Write the answer to this file. Needed for images and archives on a terminal.
    #[arg(long, short)]
    out: Option<PathBuf>,
    /// Return the started job at once instead of following it to its end.
    #[arg(long)]
    no_wait: bool,
    /// Stop following a job after this many seconds; the job itself goes on.
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,
    #[command(flatten)]
    daemon: Daemon,
}

pub(super) fn run(command: &ApiCommand) -> anyhow::Result<String> {
    match command {
        ApiCommand::List { filter, daemon } => {
            let (client, url) = daemon.client()?;
            let api = block_on(Api::fetch(&client, &url))?;
            Ok(api.list(filter.as_deref().unwrap_or_default()))
        }
        ApiCommand::Show { operation, daemon } => {
            let (client, url) = daemon.client()?;
            let api = block_on(Api::fetch(&client, &url))?;
            Ok(api.describe(api.find(operation)?))
        }
        ApiCommand::Call(call) => {
            let (client, url) = call.daemon.client()?;
            block_on(invoke(&client, &url, call))
        }
    }
}

/// The daemon's `OpenAPI` document.
struct Api {
    document: Value,
    operations: Vec<Operation>,
}

/// One operation of the document.
struct Operation {
    /// Kebab-case operation id.
    name: String,
    method: &'static str,
    path: String,
    scope: String,
    summary: String,
    parameters: Vec<Parameter>,
    /// Media type and schema of the request body, and whether it is required.
    body: Option<(String, Value, bool)>,
}

struct Parameter {
    name: String,
    place: String,
    required: bool,
    description: String,
    schema: Value,
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

/// `getGuiderHistory` and `list_jobs` as `get-guider-history` and `list-jobs`.
fn kebab(id: &str) -> String {
    let mut out = String::with_capacity(id.len() + 4);
    for ch in id.chars() {
        if ch == '_' || ch == '-' {
            out.push('-');
        } else if ch.is_ascii_uppercase() && !out.is_empty() && !out.ends_with('-') {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

/// Names compare without case and separators, so the operation id itself works too.
fn plain(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

impl Api {
    async fn fetch(client: &Client, url: &str) -> anyhow::Result<Self> {
        let document = client
            .get_json("/openapi.json")
            .await
            .with_context(|| format!("reading the API description of {url}"))?;
        Self::new(document)
    }

    fn new(document: Value) -> anyhow::Result<Self> {
        let paths = document["paths"]
            .as_object()
            .context("the API description has no paths")?;
        let mut operations = Vec::new();
        for (path, item) in paths {
            for method in METHODS {
                let Some(operation) = item.get(method) else {
                    continue;
                };
                operations.push(Operation::new(path, method, operation));
            }
        }
        operations.sort_by(|a, b| (&a.path, a.method).cmp(&(&b.path, b.method)));
        Ok(Self {
            document,
            operations,
        })
    }

    fn find(&self, name: &str) -> anyhow::Result<&Operation> {
        let wanted = plain(name);
        if let Some(found) = self
            .operations
            .iter()
            .find(|operation| plain(&operation.name) == wanted)
        {
            return Ok(found);
        }
        let near: Vec<&str> = self
            .operations
            .iter()
            .filter(|operation| !wanted.is_empty() && plain(&operation.name).contains(&wanted))
            .map(|operation| operation.name.as_str())
            .take(8)
            .collect();
        if near.is_empty() {
            bail!("no operation is named '{name}'; `ferrosky api list` shows all of them");
        }
        bail!(
            "no operation is named '{name}'; did you mean {}?",
            near.join(", ")
        )
    }

    fn list(&self, filter: &str) -> String {
        let filter = filter.to_lowercase();
        let shown: Vec<&Operation> = self
            .operations
            .iter()
            .filter(|operation| {
                [&operation.name, &operation.path, &operation.summary]
                    .iter()
                    .any(|value| value.to_lowercase().contains(&filter))
            })
            .collect();
        let width = shown
            .iter()
            .map(|operation| operation.name.len())
            .max()
            .unwrap_or_default();
        let mut out = String::new();
        for operation in &shown {
            let _ = writeln!(
                out,
                "{:<width$}  {:<7}  {:<6} {}",
                operation.name,
                operation.scope,
                operation.method.to_uppercase(),
                operation.path,
            );
        }
        let _ = write!(
            out,
            "{} of {} operations",
            shown.len(),
            self.operations.len()
        );
        out
    }

    /// Follow `$ref` and a nullable wrapper to the schema they stand for.
    fn resolve<'a>(&'a self, mut schema: &'a Value) -> &'a Value {
        for _ in 0..8 {
            if let Some(reference) = schema["$ref"].as_str() {
                let Some(target) = reference
                    .strip_prefix('#')
                    .and_then(|pointer| self.document.pointer(pointer))
                else {
                    return schema;
                };
                schema = target;
            } else if let Some(inner) = ["oneOf", "anyOf"]
                .iter()
                .find_map(|key| schema[key].as_array())
                .and_then(|variants| {
                    let mut real = variants
                        .iter()
                        .filter(|variant| variant["type"].as_str() != Some("null"));
                    real.next().filter(|_| real.next().is_none())
                })
            {
                schema = inner;
            } else {
                return schema;
            }
        }
        schema
    }

    /// Short description of a schema for people: its type, or the allowed values.
    fn kind(&self, schema: &Value) -> String {
        let schema = self.resolve(schema);
        if let Some(values) = schema["enum"].as_array() {
            return values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned)
                })
                .collect::<Vec<_>>()
                .join("|");
        }
        match &schema["type"] {
            Value::String(kind) if kind == "array" => {
                format!("list of {}", self.kind(&schema["items"]))
            }
            Value::String(kind) => kind.clone(),
            Value::Array(kinds) => kinds
                .iter()
                .filter_map(Value::as_str)
                .filter(|kind| *kind != "null")
                .collect::<Vec<_>>()
                .join("|"),
            _ => "json".to_owned(),
        }
    }

    fn describe(&self, operation: &Operation) -> String {
        let mut out = format!(
            "{}\n{} {} ({} scope)\n",
            operation.name,
            operation.method.to_uppercase(),
            operation.path,
            operation.scope
        );
        if !operation.summary.is_empty() {
            let _ = writeln!(out, "{}", operation.summary);
        }
        let mut rows = Vec::new();
        for parameter in &operation.parameters {
            rows.push((
                parameter.name.clone(),
                self.kind(&parameter.schema),
                parameter.required,
                parameter.description.clone(),
            ));
        }
        if !rows.is_empty() {
            out.push_str("\nParameters\n");
            lines(&mut out, &rows);
        }
        if let Some((media, schema, required)) = &operation.body {
            let _ = writeln!(
                out,
                "\nRequest body ({media}{})",
                if *required { "" } else { ", optional" }
            );
            let schema = self.resolve(schema);
            let mandatory = schema["required"].as_array().cloned().unwrap_or_default();
            let fields: Vec<_> = schema["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, field)| {
                    (
                        name.clone(),
                        self.kind(field),
                        mandatory.iter().any(|item| item == name),
                        text(field, "description"),
                    )
                })
                .collect();
            if fields.is_empty() {
                out.push_str("  pass it with --data\n");
            }
            lines(&mut out, &fields);
        }
        out.trim_end().to_owned()
    }
}

fn lines(out: &mut String, rows: &[(String, String, bool, String)]) {
    let width = rows.iter().map(|row| row.0.len()).max().unwrap_or_default();
    for (name, kind, required, description) in rows {
        let mark = if *required { "*" } else { " " };
        let first = description.lines().next().unwrap_or_default();
        let _ = writeln!(
            out,
            "{}",
            format!("{mark} {name:<width$}  {kind}  {first}").trim_end()
        );
    }
}

impl Operation {
    fn new(path: &str, method: &'static str, value: &Value) -> Self {
        let parameters = value["parameters"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|parameter| Parameter {
                name: text(parameter, "name"),
                place: text(parameter, "in"),
                required: parameter["required"].as_bool().unwrap_or_default(),
                description: text(parameter, "description"),
                schema: parameter["schema"].clone(),
            })
            .collect();
        let body = value["requestBody"]["content"]
            .as_object()
            .and_then(|content| content.iter().next())
            .map(|(media, content)| {
                (
                    media.clone(),
                    content["schema"].clone(),
                    value["requestBody"]["required"]
                        .as_bool()
                        .unwrap_or_default(),
                )
            });
        let summary = [text(value, "summary"), text(value, "description")]
            .into_iter()
            .find(|text| !text.is_empty())
            .unwrap_or_default();
        Self {
            name: kebab(value["operationId"].as_str().unwrap_or(path)),
            method,
            path: path.to_owned(),
            scope: value["x-ferrosky-scope"]
                .as_str()
                .unwrap_or("public")
                .to_owned(),
            summary: summary.lines().next().unwrap_or_default().to_owned(),
            parameters,
            body,
        }
    }
}

/// A request ready to be sent.
#[derive(Debug)]
struct Prepared {
    path: String,
    headers: Vec<(String, String)>,
    body: Option<(String, Vec<u8>)>,
}

fn set_field(target: &mut Map<String, Value>, name: &str, value: Value) -> anyhow::Result<()> {
    let Some((first, rest)) = name.split_once('.') else {
        target.insert(name.to_owned(), value);
        return Ok(());
    };
    let inner = target.entry(first).or_insert_with(|| json!({}));
    set_field(
        inner
            .as_object_mut()
            .with_context(|| format!("{first} is not an object"))?,
        rest,
        value,
    )
}

/// Sort `name=value` pairs into the path, the query, the headers and the JSON body.
fn prepare(
    api: &Api,
    operation: &Operation,
    values: &[String],
    data: Option<Vec<u8>>,
) -> anyhow::Result<Prepared> {
    let usage = || format!("see `ferrosky api show {}`", operation.name);
    let mut path = operation.path.clone();
    let mut query = String::new();
    let mut headers = Vec::new();
    let mut fields = Map::new();
    let mut given = Vec::new();
    for pair in values {
        let (name, value) = pair
            .split_once('=')
            .with_context(|| format!("expected NAME=VALUE, got '{pair}'"))?;
        if let Some(parameter) = operation
            .parameters
            .iter()
            .find(|parameter| parameter.name.eq_ignore_ascii_case(name))
        {
            given.push(parameter.name.as_str());
            match parameter.place.as_str() {
                "path" => {
                    path = path.replace(&format!("{{{}}}", parameter.name), &encode(value));
                }
                "query" => {
                    let mark = if query.is_empty() { '?' } else { '&' };
                    let _ = write!(query, "{mark}{}={}", parameter.name, encode(value));
                }
                _ => headers.push((parameter.name.clone(), value.to_owned())),
            }
            continue;
        }
        let Some((media, schema, _)) = &operation.body else {
            bail!("{} has no parameter '{name}'; {}", operation.name, usage());
        };
        ensure!(
            media.ends_with("json"),
            "{} takes a {media} body from --data",
            operation.name
        );
        // A field of text type keeps its value as typed, so a target may be called `31`.
        let mut field = api.resolve(schema);
        for part in name.split('.') {
            field = api.resolve(&field["properties"][part]);
        }
        let value = if api.kind(field) == "string" || field["enum"].is_array() {
            Value::from(value)
        } else {
            serde_json::from_str(value).unwrap_or_else(|_| Value::from(value))
        };
        set_field(&mut fields, name, value)?;
    }
    if let Some(missing) = operation
        .parameters
        .iter()
        .find(|parameter| parameter.required && !given.contains(&parameter.name.as_str()))
    {
        bail!("{} needs {}=...; {}", operation.name, missing.name, usage());
    }
    let body = match (&operation.body, data) {
        (None, Some(_)) => bail!("{} takes no request body", operation.name),
        (None, None) => None,
        (Some((media, ..)), Some(data)) if media.ends_with("json") => {
            let mut value: Value =
                serde_json::from_slice(&data).context("the request body is not valid JSON")?;
            if !fields.is_empty() {
                let target = value
                    .as_object_mut()
                    .context("only a JSON object can be combined with NAME=VALUE fields")?;
                target.extend(fields);
            }
            Some((media.clone(), serde_json::to_vec(&value)?))
        }
        (Some((media, ..)), Some(data)) => Some((media.clone(), data)),
        (Some((media, ..)), None) if media.ends_with("json") => {
            Some((media.clone(), serde_json::to_vec(&Value::Object(fields))?))
        }
        (Some((media, _, required)), None) => {
            ensure!(
                !required,
                "{} needs a {media} body from --data",
                operation.name
            );
            None
        }
    };
    Ok(Prepared {
        path: path + &query,
        headers,
        body,
    })
}

fn read_data(data: &str) -> anyhow::Result<Vec<u8>> {
    if data == "-" {
        let mut bytes = Vec::new();
        std::io::stdin().lock().read_to_end(&mut bytes)?;
        return Ok(bytes);
    }
    match data.strip_prefix('@') {
        Some(path) => std::fs::read(path).with_context(|| format!("reading {path}")),
        None => Ok(data.as_bytes().to_vec()),
    }
}

async fn invoke(client: &Client, url: &str, call: &Call) -> anyhow::Result<String> {
    let api = Api::fetch(client, url).await?;
    let operation = api.find(&call.operation)?;
    let data = call.data.as_deref().map(read_data).transpose()?;
    let request = prepare(&api, operation, &call.values, data)?;
    let mut response = client
        .raw(
            operation.method.to_uppercase().parse()?,
            &request.path,
            &request.headers,
            request
                .body
                .map(|(media, bytes)| (media, bytes.into()))
                .as_ref()
                .map(|(media, bytes): &(String, bytes::Bytes)| (media.as_str(), bytes.clone())),
        )
        .await
        .with_context(|| format!("{} on {url}", operation.name))?;
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned()
    };
    let (media, etag) = (header("content-type"), header("etag"));
    if !etag.is_empty() {
        // Replacing operations take it as `If-Match=...`.
        eprintln!("ETag: {etag}");
    }
    if response.status().as_u16() == 202 {
        let body = response.bytes().await?;
        let Ok(job) = serde_json::from_slice::<Job>(&body) else {
            return output(call.out.as_deref(), &body, &media);
        };
        if call.no_wait {
            return output(call.out.as_deref(), &body, &media);
        }
        eprintln!("Started {} (job {}). Ctrl+C cancels it.", job.kind, job.id);
        let job = follow(client, job, call.timeout.map(Duration::from_secs), progress).await?;
        let shown = output(call.out.as_deref(), &serde_json::to_vec(&job)?, &media)?;
        // Cancelling a job is an operation too, and then its cancellation is the success.
        let cancelled = operation.path == "/jobs/{id}" && job.state == JobState::Cancelled;
        if let Err(error) = succeeded(&job)
            && !cancelled
        {
            println!("{shown}");
            return Err(error);
        }
        return Ok(shown);
    }
    if let Some(path) = &call.out {
        let size = download(&mut response, path).await?;
        return Ok(format!("Saved {size} bytes to {}", path.display()));
    }
    if !media.contains("json") && !media.starts_with("text/") && !media.is_empty() {
        ensure!(
            !std::io::stdout().is_terminal(),
            "the answer is {media}; save it with --out FILE"
        );
        let mut stdout = std::io::stdout().lock();
        while let Some(chunk) = response.chunk().await? {
            stdout.write_all(&chunk)?;
        }
        stdout.flush()?;
        return Ok(String::new());
    }
    output(None, &response.bytes().await?, &media)
}

fn progress(job: &Job) -> String {
    let language = Language::detect();
    let state = state_word(language, job.state);
    let mut line = match job.progress.fraction {
        Some(fraction) => format!("{:>5} %  {state}", language.decimal(fraction * 100.0, 1)),
        None => state,
    };
    if let Some(message) = &job.progress.message {
        let _ = write!(line, "  {message}");
    }
    line
}

/// Stream the answer next to its destination and rename it when it is complete.
async fn download(response: &mut reqwest::Response, path: &Path) -> anyhow::Result<u64> {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let result = async {
        let mut file =
            std::fs::File::create(&part).with_context(|| format!("writing {}", part.display()))?;
        let mut size = 0;
        while let Some(chunk) = response.chunk().await? {
            file.write_all(&chunk)?;
            size += chunk.len() as u64;
        }
        file.sync_all()?;
        drop(file);
        std::fs::rename(&part, path).with_context(|| format!("writing {}", path.display()))?;
        Ok(size)
    }
    .await;
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn output(out: Option<&Path>, body: &[u8], media: &str) -> anyhow::Result<String> {
    if let Some(path) = out {
        std::fs::write(path, body).with_context(|| format!("writing {}", path.display()))?;
        return Ok(format!("Saved {} bytes to {}", body.len(), path.display()));
    }
    if media.contains("json") {
        let value: Value =
            serde_json::from_slice(body).map_err(|error| anyhow!("invalid answer: {error}"))?;
        return Ok(serde_json::to_string_pretty(&value)?);
    }
    Ok(String::from_utf8_lossy(body).trim_end().to_owned())
}

#[cfg(test)]
mod tests;
