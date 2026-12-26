// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `notifications/progress` for a tool call that asked for it (a `progressToken` in `_meta`).
//!
//! While the call runs, the job events of the daemon are followed. The first `job.created` after
//! the call started names "its" job; a later one (a tool that runs several jobs in a row) takes
//! over. `job.progress` of that job goes out at most four times a second, latest value wins.
//! The `progress` number counts up over all jobs of the call (`index + fraction`), as the
//! protocol demands.

use crate::backend::Backend;
use crate::notify::Throttle;
use futures::StreamExt as _;
use rmcp::RoleServer;
use rmcp::model::{ProgressNotificationParam, ProgressToken};
use rmcp::service::Peer;
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Shortest time between two progress notifications of one call.
pub const EVERY: Duration = Duration::from_millis(250);

/// What one `job.progress` event says.
#[derive(Clone, Debug, PartialEq)]
struct Step {
    progress: f64,
    message: Option<String>,
}

/// Follow the jobs of a call until `stop` is cancelled.
#[must_use]
pub fn forward(
    backend: &Arc<dyn Backend>,
    peer: Peer<RoleServer>,
    token: ProgressToken,
    stop: CancellationToken,
) -> JoinHandle<()> {
    // Subscribe now, not in the task: the job may start before the task first runs.
    let mut events = backend.events(
        vec!["job.created".to_owned(), "job.progress".to_owned()],
        None,
    );
    tokio::spawn(async move {
        let mut throttle = Throttle::new(EVERY);
        let mut job: Option<String> = None;
        let mut index = 0_u32;
        let mut last = 0.0_f64;
        loop {
            let wait = throttle.due_at().map_or(Duration::from_secs(3600), |at| {
                at.saturating_duration_since(Instant::now())
            });
            let step = tokio::select! {
                () = stop.cancelled() => return,
                () = tokio::time::sleep(wait) => throttle.release(Instant::now()),
                event = events.next() => {
                    let Some(event) = event else { return };
                    let id = event.data.get("id").and_then(Value::as_str).map(str::to_owned);
                    match event.topic.as_str() {
                        "job.created" => {
                            if job.is_some() {
                                index += 1;
                            }
                            job = id;
                            None
                        }
                        "job.progress" if id.is_some() && id == job => {
                            let fraction = event
                                .data
                                .pointer("/progress/fraction")
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0)
                                .clamp(0.0, 1.0);
                            let message = event
                                .data
                                .pointer("/progress/message")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            throttle.offer(
                                Step { progress: f64::from(index) + fraction, message },
                                Instant::now(),
                            )
                        }
                        _ => None,
                    }
                }
            };
            if let Some(step) = step {
                // Strictly increasing, whatever order the events came in.
                last = step.progress.max(last + 1e-6);
                let mut param = ProgressNotificationParam::new(token.clone(), last);
                param.message = step.message;
                if peer.notify_progress(param).await.is_err() {
                    return;
                }
            }
        }
    })
}
