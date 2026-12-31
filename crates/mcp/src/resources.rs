// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! MCP resources: read-only views of the observatory under `ferrosky://`.
//!
//! The list and the templates are static; a read runs the same operations as the matching tool,
//! through the [`Backend`](crate::Backend), so the scope check and the data are the daemon's.
//! Nothing here knows the `rmcp` types.

use crate::exec::Runner;
use crate::output::ToolOutput;
use serde_json::{Map, Value, json};

/// Scheme of every resource URI.
pub const SCHEME: &str = "ferrosky://";

/// A resource with a fixed URI.
#[derive(Clone, Copy, Debug)]
pub struct StaticResource {
    /// URI.
    pub uri: &'static str,
    /// Programmatic name.
    pub name: &'static str,
    /// What it shows.
    pub description: &'static str,
    /// Media type of its content.
    pub mime: &'static str,
}

/// A resource family addressed by an id in the URI.
#[derive(Clone, Copy, Debug)]
pub struct ResourceTemplate {
    /// RFC 6570 template.
    pub uri_template: &'static str,
    /// Programmatic name.
    pub name: &'static str,
    /// What it shows.
    pub description: &'static str,
    /// Media type of its content.
    pub mime: &'static str,
}

/// The static resources.
pub const STATIC: &[StaticResource] = &[
    StaticResource {
        uri: "ferrosky://status",
        name: "status",
        description: "Devices, sequencer, guider and running jobs in one document (as get_status).",
        mime: "application/json",
    },
    StaticResource {
        uri: "ferrosky://sequence/current",
        name: "sequence-current",
        description: "The loaded sequence: run state and tree (as get_sequence).",
        mime: "application/json",
    },
    StaticResource {
        uri: "ferrosky://logs/recent",
        name: "logs-recent",
        description: "The newest warnings and errors of the daemon log.",
        mime: "application/json",
    },
    StaticResource {
        uri: "ferrosky://images/latest",
        name: "images-latest",
        description: "The newest image as a JPEG of at most 1024 px.",
        mime: "image/jpeg",
    },
    StaticResource {
        uri: "ferrosky://session/report",
        name: "session-report",
        description: "The report of the newest observing session (as get_session_summary).",
        mime: "application/json",
    },
    StaticResource {
        uri: "ferrosky://site",
        name: "site",
        description: "The observing site of the active profile: position, elevation and time zone. \
                      With `configured: false` it is only an example: ask for the real site.",
        mime: "application/json",
    },
    StaticResource {
        uri: "ferrosky://night",
        name: "night",
        description: "Sun and moon times of the current observing night (as get_night).",
        mime: "application/json",
    },
];

/// The resource templates.
pub const TEMPLATES: &[ResourceTemplate] = &[
    ResourceTemplate {
        uri_template: "ferrosky://images/{id}",
        name: "image",
        description: "An image of the history as a JPEG of at most 1024 px.",
        mime: "image/jpeg",
    },
    ResourceTemplate {
        uri_template: "ferrosky://jobs/{id}",
        name: "job",
        description: "One job: state, progress, result or error.",
        mime: "application/json",
    },
    ResourceTemplate {
        uri_template: "ferrosky://notifications/reports/{id}",
        name: "session-report-by-id",
        description: "A stored session report.",
        mime: "application/json",
    },
];

/// What a URI names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
    /// The result of a curated tool without arguments.
    Tool(&'static str),
    /// The newest image.
    LatestImage,
    /// An image by id.
    Image(String),
    /// A job by id.
    Job(String),
    /// A stored report by id.
    Report(String),
    /// The site.
    Site,
}

fn id_of(rest: &str, prefix: &str) -> Option<String> {
    let id = rest.strip_prefix(prefix)?;
    (!id.is_empty() && !id.contains(['/', '?', '#'])).then(|| id.to_owned())
}

/// Resolve a URI. `None` for a URI that is no resource of this server.
#[must_use]
pub fn resolve(uri: &str) -> Option<Resolved> {
    let rest = uri.strip_prefix(SCHEME)?;
    Some(match rest {
        "status" => Resolved::Tool("get_status"),
        "sequence/current" => Resolved::Tool("get_sequence"),
        "logs/recent" => Resolved::Tool("read_log"),
        "session/report" => Resolved::Tool("get_session_summary"),
        "night" => Resolved::Tool("get_night"),
        "site" => Resolved::Site,
        "images/latest" => Resolved::LatestImage,
        _ => {
            if let Some(id) = id_of(rest, "images/") {
                Resolved::Image(id)
            } else if let Some(id) = id_of(rest, "jobs/") {
                Resolved::Job(id)
            } else {
                Resolved::Report(id_of(rest, "notifications/reports/")?)
            }
        }
    })
}

/// The content of a resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// JSON text.
    Text {
        /// Media type.
        mime: String,
        /// The text.
        text: String,
    },
    /// Bytes (an image).
    Blob {
        /// Media type.
        mime: String,
        /// The bytes.
        bytes: Vec<u8>,
    },
}

/// A resource that could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadError {
    /// HTTP status of the failed operation.
    pub status: u16,
    /// What went wrong, as the daemon said it.
    pub message: String,
}

fn failure(output: &ToolOutput) -> ReadError {
    let message = output.text.first().cloned().unwrap_or_default();
    let status = message
        .split(' ')
        .next()
        .and_then(|first| first.parse::<u16>().ok())
        .unwrap_or_else(|| if message.contains("empty") { 404 } else { 500 });
    ReadError { status, message }
}

fn json_content(output: ToolOutput) -> Result<Content, ReadError> {
    if output.is_error {
        return Err(failure(&output));
    }
    Ok(Content::Text {
        mime: "application/json".to_owned(),
        text: output
            .text
            .into_iter()
            .next()
            .unwrap_or_else(|| "null".to_owned()),
    })
}

fn image_content(output: ToolOutput) -> Result<Content, ReadError> {
    if output.is_error {
        return Err(failure(&output));
    }
    output
        .images
        .into_iter()
        .next()
        .map(|(mime, bytes)| Content::Blob { mime, bytes })
        .ok_or_else(|| ReadError {
            status: 502,
            message: "the daemon returned no picture".to_owned(),
        })
}

/// A plain operation call as a resource read.
async fn operation(runner: &Runner<'_>, id: &str, args: Value) -> Result<Content, ReadError> {
    match runner.call(id, &args, None).await {
        Ok(outcome) => json_content(crate::output::from_outcome(&outcome)),
        Err(output) => Err(failure(&output)),
    }
}

/// The site, with `configured: false` while it is only the example of a new profile. A program
/// would otherwise take those coordinates for the real ones.
async fn site(runner: &Runner<'_>) -> Result<Content, ReadError> {
    let call = async |id| match runner.call(id, &json!({}), None).await {
        Ok(outcome) if outcome.status < 400 => Ok(outcome),
        Ok(outcome) => Err(failure(&crate::output::from_outcome(&outcome))),
        Err(output) => Err(failure(&output)),
    };
    let mut outcome = call("get_site").await?;
    let profile = call("get_active").await?;
    let configured = serde_json::from_slice::<Value>(&profile.body)
        .ok()
        .and_then(|profile| profile.get("siteConfigured").cloned());
    if let (Some(configured), Ok(Value::Object(mut site))) =
        (configured, serde_json::from_slice(&outcome.body))
    {
        site.insert("configured".to_owned(), configured);
        outcome.body = Value::Object(site).to_string().into_bytes();
    }
    json_content(crate::output::from_outcome(&outcome))
}

/// Read a resource. Every read goes through the backend of `runner`.
///
/// # Errors
///
/// [`ReadError`] with the status of the failed operation; a missing id is `404`.
pub async fn read(runner: &Runner<'_>, resolved: &Resolved) -> Result<Content, ReadError> {
    match resolved {
        Resolved::Tool(name) => {
            let Some(spec) = crate::core_tools::specs().iter().find(|s| s.name == *name) else {
                return Err(ReadError {
                    status: 500,
                    message: format!("the server has no tool `{name}`"),
                });
            };
            json_content(runner.run(spec, Map::new()).await)
        }
        Resolved::Site => site(runner).await,
        Resolved::LatestImage => image_content(runner.image(&Map::new()).await),
        Resolved::Image(id) => {
            let mut args = Map::new();
            args.insert("id".into(), json!(id));
            image_content(runner.image(&args).await)
        }
        Resolved::Job(id) => operation(runner, "get_job", json!({"id": id})).await,
        Resolved::Report(id) => {
            // The details hold every frame of a night: too much for a conversation.
            let args = json!({"id": id, "details": false});
            operation(runner, "getSessionReport", args).await
        }
    }
}

/// The resource URIs that a daemon event changes, for `resources/updated`.
#[must_use]
pub fn affected(topic: &str, data: &Value) -> Vec<String> {
    let uri = |rest: &str| format!("{SCHEME}{rest}");
    let mut out = Vec::new();
    let group = topic.split('.').next().unwrap_or(topic);
    match group {
        "job" => {
            out.push(uri("status"));
            if let Some(id) = data.get("id").and_then(Value::as_str) {
                out.push(uri(&format!("jobs/{id}")));
            }
        }
        "image" => {
            out.push(uri("images/latest"));
            let id = data
                .get("id")
                .or_else(|| data.get("imageId"))
                .and_then(Value::as_str);
            if let Some(id) = id {
                out.push(uri(&format!("images/{id}")));
            }
        }
        "sequence" | "sequencer" => {
            out.push(uri("sequence/current"));
            out.push(uri("status"));
        }
        "device" | "imaging" | "guider" | "mount" | "focuser" | "dome" | "safety" | "polar" => {
            out.push(uri("status"));
        }
        "notification" => out.push(uri("session/report")),
        "site" => {
            out.push(uri("site"));
            out.push(uri("night"));
        }
        "log" => out.push(uri("logs/recent")),
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_uri_and_template_resolves() {
        for resource in STATIC {
            assert!(resolve(resource.uri).is_some(), "{}", resource.uri);
        }
        for template in TEMPLATES {
            let uri = template.uri_template.replace("{id}", "abc");
            assert!(resolve(&uri).is_some(), "{uri}");
        }
        assert_eq!(resolve("ferrosky://nothing"), None);
        assert_eq!(resolve("ferrosky://images/"), None);
        assert_eq!(resolve("ferrosky://jobs/a/b"), None);
        assert_eq!(resolve("https://status"), None);
    }

    #[test]
    fn events_name_the_resources_they_change() {
        let data = json!({"id": "j1"});
        let uris = affected("job.progress", &data);
        assert!(uris.contains(&"ferrosky://jobs/j1".to_owned()));
        assert!(
            affected("image.saved", &json!({"id": "i1"}))
                .contains(&"ferrosky://images/latest".to_owned())
        );
        assert_eq!(affected("weather.state", &json!({})).len(), 0);
    }
}
