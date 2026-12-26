// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Run a [`ToolSpec`]: validate the call, apply the guards and execute its [`Plan`] through the
//! [`Backend`]. Every REST call goes through the same router, scope check and job model as an
//! HTTP request.

use crate::backend::{Backend, Caller, CallerKind, OperationCall, OperationOutcome};
use crate::catalogue::Catalogue;
use crate::output::{ToolOutput, from_outcome};
use crate::shape;
use crate::spec::{Guard, Plan, Step, ToolSpec, resolve};
use ferrosky_proto::Scope;
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::time::Instant;

/// Reason id of a hardware tool that was refused because a sequence runs.
pub const SEQUENCE_RUNNING_REASON: &str = "sequence-running";
/// Largest edge of an image the tools return.
pub const MAX_IMAGE_PX: u64 = 1024;
const JPEG_QUALITY: u64 = 85;
/// How long a capture waits for the measurement of its stars.
const MEASURE_WAIT: Duration = Duration::from_secs(10);
/// How long `start_guiding` waits for the connection of the guider, in seconds.
const CONNECT_WAIT: u64 = 30;
/// Time between two looks at a job or an image.
const POLL: Duration = Duration::from_millis(250);

/// Everything a tool call needs.
pub struct Runner<'a> {
    /// Where operations run.
    pub backend: &'a dyn Backend,
    /// Operation index of the daemon.
    pub catalogue: &'a Catalogue,
    /// Who calls.
    pub caller: &'a Caller,
}

/// A problem result in the shape the REST API gives, without having called it.
pub(crate) fn refusal(status: u16, code: &str, reason: &str, detail: &str) -> ToolOutput {
    let doc = json!({
        "type": "about:blank", "status": status, "code": code, "detail": detail, "reason": reason
    });
    ToolOutput {
        is_error: true,
        text: vec![
            format!("{status} {code} [{reason}]: {detail}"),
            doc.to_string(),
        ],
        structured: None,
        images: Vec::new(),
    }
}

/// A job that ended in `failed` or `cancelled` is an error for the model: the call did not do
/// what it was asked to, although the REST answer is `200`.
fn job_aware(mut output: ToolOutput) -> ToolOutput {
    let Some(job) = output
        .structured
        .as_ref()
        .filter(|v| v.get("kind").is_some())
    else {
        return output;
    };
    let state = job.get("state").and_then(Value::as_str).unwrap_or_default();
    if state != "failed" && state != "cancelled" {
        return output;
    }
    let kind = job.get("kind").and_then(Value::as_str).unwrap_or("job");
    let detail = job
        .pointer("/error/detail")
        .and_then(Value::as_str)
        .unwrap_or("no further detail");
    let summary = match job.pointer("/error/reason").and_then(Value::as_str) {
        Some(reason) => format!("job {state} [{reason}]: {kind}: {detail}"),
        None => format!("job {state}: {kind}: {detail}"),
    };
    output.text.insert(0, summary);
    output.is_error = true;
    output
}

fn json_body(outcome: &OperationOutcome) -> Option<Value> {
    serde_json::from_slice(&outcome.body).ok()
}

/// The answer without the members that the step leaves out; `None` when it leaves nothing out.
fn shorten(step: &Step, outcome: &OperationOutcome) -> Option<Value> {
    let mut answer = json_body(outcome)?;
    let tidied = shape::job(&mut answer);
    if step.without.is_empty() && step.only.is_none() && step.shape.is_none() && !tidied {
        return None;
    }
    if let Some(shape) = step.shape {
        shape(&mut answer);
    }
    if let Some(object) = answer.as_object_mut() {
        object.retain(|key, _| !step.without.contains(&key.as_str()));
    }
    Some(match step.only {
        Some(key) => answer.get(key).cloned().unwrap_or(Value::Null),
        None => answer,
    })
}

fn finished(job: &Value) -> bool {
    matches!(
        job.get("state").and_then(Value::as_str),
        Some("succeeded" | "failed" | "cancelled")
    )
}

impl Runner<'_> {
    /// Run one tool call.
    pub async fn run(&self, spec: &ToolSpec, raw: Map<String, Value>) -> ToolOutput {
        let mut args = match spec.validate(raw) {
            Ok(args) => args,
            Err(message) => return ToolOutput::error(format!("invalid arguments: {message}")),
        };
        if !self.caller.scope.grants(spec.scope) {
            return refusal(
                403,
                "forbidden",
                "auth-scope-required",
                &format!(
                    "scope `{}` is required for `{}`",
                    spec.scope.as_str(),
                    spec.name
                ),
            );
        }
        if spec.needs_token && self.caller.kind == CallerKind::Tokenless {
            return refusal(
                403,
                "forbidden",
                "mcp-token-required",
                &format!(
                    "`{}` needs a bearer token; callers without one cannot use it",
                    spec.name
                ),
            );
        }
        if let Some(refused) = self.guard(spec, &args).await {
            return refused;
        }
        // The daemon checks the horizon too, unless an administrator insists.
        let forced = args.remove("force").and_then(|force| force.as_bool()) == Some(true);
        args.insert("guarded".into(), json!(!forced));
        if spec.job
            && !args.contains_key("wait_seconds")
            && let Some(default) = spec.default_wait
        {
            args.insert("wait_seconds".into(), json!(default));
        }
        let output = match &spec.plan {
            Plan::One(step) => self.one(step, &args, &Map::new()).await,
            Plan::Switch {
                arg,
                cases,
                default,
            } => {
                let key = args.get(*arg).map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                });
                let chosen = key
                    .as_deref()
                    .and_then(|key| cases.iter().find(|(case, _)| *case == key).map(|(_, s)| s))
                    .or(default.as_ref());
                match chosen {
                    Some(step) => self.one(step, &args, &Map::new()).await,
                    None => ToolOutput::error(format!("argument `{arg}` is required")),
                }
            }
            Plan::Merge(parts) => self.merge(parts, &args).await,
            Plan::Chain(steps) => self.chain(steps, &args).await,
            Plan::Capture => self.capture(&args).await,
            Plan::Image => self.image(&args).await,
            Plan::Guide(step) => self.guide(step, &args).await,
            Plan::Job => self.job(&args).await,
        };
        // A job that ended in failure is an error for the model; plain queries about jobs are not.
        if spec.job && !matches!(spec.plan, Plan::Capture) {
            job_aware(output)
        } else {
            output
        }
    }

    /// The sequence guard: hardware tools wait for the sequence unless `force` is set.
    async fn guard(&self, spec: &ToolSpec, args: &Map<String, Value>) -> Option<ToolOutput> {
        if spec.guard != Guard::Sequence {
            return None;
        }
        if args.get("force").and_then(Value::as_bool) == Some(true) {
            return if self.caller.scope.grants(Scope::Admin) {
                None
            } else {
                Some(refusal(
                    403,
                    "forbidden",
                    "auth-scope-required",
                    "`force` needs the `admin` scope",
                ))
            };
        }
        let state = match self.call("getSequencerState", &json!({}), None).await {
            Ok(outcome) => json_body(&outcome),
            // A daemon without the sequencer has nothing that could be running.
            Err(_) => None,
        };
        let running = state
            .as_ref()
            .and_then(|s| s.get("status"))
            .and_then(Value::as_str)
            == Some("running");
        running.then(|| {
            refusal(
                409,
                "sequence-running",
                SEQUENCE_RUNNING_REASON,
                &format!(
                    "a sequence is running, so `{}` is refused; stop it with `stop_sequence` or \
                     pass `force` (admin)",
                    spec.name
                ),
            )
        })
    }

    /// Call one operation with prepared arguments.
    pub(crate) async fn call(
        &self,
        operation_id: &str,
        args: &Value,
        wait: Option<u64>,
    ) -> Result<OperationOutcome, ToolOutput> {
        let Some(op) = self.catalogue.operation(operation_id) else {
            return Err(ToolOutput::error(format!(
                "the daemon has no operation `{operation_id}`"
            )));
        };
        let mut map = args.as_object().cloned().unwrap_or_default();
        if let Some(wait) = wait {
            map.insert("waitS".into(), json!(wait));
        }
        let prepared = op
            .prepare(&map)
            .map_err(|e| ToolOutput::error(format!("invalid arguments: {e}")))?;
        let outcome = self
            .backend
            .call(OperationCall {
                caller: self.caller.clone(),
                method: prepared.method,
                path_and_query: prepared.path_and_query,
                headers: prepared.headers,
                body: prepared.body,
            })
            .await;
        if outcome.status >= 400 {
            return Err(from_outcome(&outcome));
        }
        Ok(outcome)
    }

    async fn step(
        &self,
        step: &Step,
        args: &Map<String, Value>,
        bound: &Map<String, Value>,
    ) -> Result<OperationOutcome, ToolOutput> {
        let template = resolve(&step.args, args, bound).unwrap_or_else(|| json!({}));
        self.call(step.op, &template, None).await
    }

    async fn one(
        &self,
        step: &Step,
        args: &Map<String, Value>,
        bound: &Map<String, Value>,
    ) -> ToolOutput {
        match self.step(step, args, bound).await {
            Ok(outcome) => match shorten(step, &outcome) {
                Some(short) => ToolOutput::json(short),
                None => from_outcome(&outcome),
            },
            Err(error) => error,
        }
    }

    async fn merge(&self, parts: &[(&'static str, Step)], args: &Map<String, Value>) -> ToolOutput {
        let mut merged = Map::new();
        let bound = Map::new();
        for (key, step) in parts {
            match self.step(step, args, &bound).await {
                Ok(outcome) => {
                    let answer = shorten(step, &outcome).or_else(|| json_body(&outcome));
                    merged.insert((*key).to_owned(), answer.unwrap_or(Value::Null));
                }
                Err(error) => return error,
            }
        }
        ToolOutput::json(Value::Object(merged))
    }

    async fn chain(&self, steps: &[Step], args: &Map<String, Value>) -> ToolOutput {
        let mut bound = Map::new();
        let mut last = ToolOutput::error("the tool has no steps");
        for step in steps {
            match self.step(step, args, &bound).await {
                Ok(outcome) => {
                    if let Some(key) = step.bind {
                        bound.insert(key.to_owned(), json_body(&outcome).unwrap_or(Value::Null));
                    }
                    last = from_outcome(&outcome);
                }
                Err(error) => return error,
            }
        }
        last
    }

    /// A JPEG preview of an image, at most [`MAX_IMAGE_PX`] wide.
    async fn preview(&self, id: &str, width: u64) -> Result<Vec<u8>, ToolOutput> {
        let outcome = self
            .call(
                "getImagePreview",
                &json!({
                    "id": id,
                    "width": width.min(MAX_IMAGE_PX),
                    "format": "jpeg",
                    "quality": JPEG_QUALITY,
                    "stretch": "auto"
                }),
                None,
            )
            .await?;
        if outcome.content_type.as_deref() != Some("image/jpeg") {
            return Err(ToolOutput::error("the daemon returned no JPEG preview"));
        }
        Ok(outcome.body)
    }

    async fn image_document(&self, id: &str) -> Result<Value, ToolOutput> {
        let outcome = self.call("getImage", &json!({"id": id}), None).await?;
        json_body(&outcome).ok_or_else(|| ToolOutput::error("the daemon returned no image"))
    }

    /// The image once its stars are measured and its file is written. Both happen after the
    /// capture job; a frame without them is returned after [`MEASURE_WAIT`].
    async fn measured_image(&self, id: &str, save: bool) -> Result<Value, ToolOutput> {
        let deadline = Instant::now() + MEASURE_WAIT;
        loop {
            let image = self.image_document(id).await?;
            let measured = image.get("starCount").is_some_and(|count| !count.is_null());
            let saved = !save || image.get("saved").and_then(Value::as_bool) == Some(true);
            if (measured && saved) || Instant::now() >= deadline {
                return Ok(image);
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// `start_guiding`: with the guider of the profile, unless another one is connected.
    async fn guide(&self, step: &Step, args: &Map<String, Value>) -> ToolOutput {
        let state = match self.call("getGuider", &json!({}), None).await {
            Ok(outcome) => json_body(&outcome).unwrap_or(Value::Null),
            Err(error) => return error,
        };
        if state.get("connected").and_then(Value::as_bool) == Some(false) {
            match self
                .call("connectGuider", &json!({"body": {}}), Some(CONNECT_WAIT))
                .await
            {
                Ok(outcome) => {
                    let failed = json_body(&outcome).is_some_and(|job| {
                        !matches!(job.get("state").and_then(Value::as_str), Some("succeeded"))
                    });
                    if failed {
                        return from_outcome(&outcome);
                    }
                }
                Err(error) => return error,
            }
        }
        self.one(step, args, &Map::new()).await
    }

    /// `get_job`: the job, after its end or after `wait_seconds`.
    async fn job(&self, args: &Map<String, Value>) -> ToolOutput {
        let wait = args.get("wait_seconds").and_then(Value::as_u64);
        let deadline = Instant::now() + Duration::from_secs(wait.unwrap_or(0));
        let request = json!({"id": args.get("job_id")});
        loop {
            let outcome = match self.call("get_job", &request, None).await {
                Ok(outcome) => outcome,
                Err(error) => return error,
            };
            let Some(mut job) = json_body(&outcome) else {
                return from_outcome(&outcome);
            };
            if finished(&job) || Instant::now() >= deadline {
                shape::job(&mut job);
                return ToolOutput::json(job);
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// The metrics worth returning with a picture.
    fn metrics(image: &Value) -> Value {
        let pick = |key: &str| image.get(key).cloned().unwrap_or(Value::Null);
        json!({
            "id": pick("id"),
            "capturedAt": pick("capturedAt"),
            "type": pick("type"),
            "exposureS": pick("exposureS"),
            "filter": pick("filter"),
            "targetName": pick("targetName"),
            "widthPx": pick("widthPx"),
            "heightPx": pick("heightPx"),
            "starCount": pick("starCount"),
            "hfrPx": pick("hfrPx"),
            "fwhmPx": pick("fwhmPx"),
            "eccentricity": pick("eccentricity"),
            "stats": pick("stats"),
            "saved": pick("saved"),
        })
    }

    async fn capture(&self, args: &Map<String, Value>) -> ToolOutput {
        let save = args.get("save").and_then(Value::as_bool).unwrap_or(false);
        let template = json!({
            "exposureS": "$exposure_seconds", "filter": "$filter", "gain": "$gain",
            "offset": "$offset", "binning": "$binning", "save": save, "count": 1,
            "targetName": "$target_name",
            "type": if save { "light" } else { "snapshot" }
        });
        let mut body = resolve(&template, args, &Map::new()).unwrap_or_else(|| json!({}));
        if let Some(object) = body.as_object_mut() {
            object.insert("save".into(), json!(save));
        }
        let wait = args.get("wait_seconds").and_then(Value::as_u64);
        let started = match self
            .call("startCapture", &json!({"body": body}), wait)
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => return error,
        };
        let Some(job) = json_body(&started) else {
            return ToolOutput::error("the daemon returned no job");
        };
        let state = job.get("state").and_then(Value::as_str).unwrap_or_default();
        if state != "succeeded" {
            let mut out = ToolOutput::json(json!({ "job": job }));
            out.is_error = state == "failed" || state == "cancelled";
            return out;
        }
        let Some(id) = job
            .pointer("/result/imageId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return ToolOutput::json(json!({ "job": job }));
        };
        let image = match self.measured_image(&id, save).await {
            Ok(image) => image,
            Err(error) => return error,
        };
        let mut out = ToolOutput::json(json!({ "job": job, "image": Self::metrics(&image) }));
        match self.preview(&id, MAX_IMAGE_PX).await {
            Ok(jpeg) => out.images.push(("image/jpeg".to_owned(), jpeg)),
            Err(error) => out
                .text
                .push(format!("no preview: {}", error.text.join(" "))),
        }
        out
    }

    pub(crate) async fn image(&self, args: &Map<String, Value>) -> ToolOutput {
        let id = if let Some(id) = args.get("id").and_then(Value::as_str) {
            id.to_owned()
        } else {
            let listed = match self.call("listImages", &json!({"limit": 1}), None).await {
                Ok(outcome) => json_body(&outcome),
                Err(error) => return error,
            };
            let newest = listed
                .as_ref()
                .and_then(|page| page.pointer("/items/0/id"))
                .and_then(Value::as_str);
            let Some(id) = newest else {
                return ToolOutput::error("the image history is empty");
            };
            id.to_owned()
        };
        let image = match self.image_document(&id).await {
            Ok(image) => image,
            Err(error) => return error,
        };
        let width = args
            .get("width")
            .and_then(Value::as_u64)
            .unwrap_or(MAX_IMAGE_PX);
        let mut out = ToolOutput::json(json!({ "image": Self::metrics(&image) }));
        match self.preview(&id, width).await {
            Ok(jpeg) => out.images.push(("image/jpeg".to_owned(), jpeg)),
            Err(error) => return error,
        }
        out
    }
}
