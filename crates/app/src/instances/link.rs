// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The line between the main instance and one it started: JSON lines over the standard input and
//! output of the child. Both sides may ask. The end of the line ends the child, so none is left
//! behind when the main instance goes away.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::InstanceRole;
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::sync::{mpsc, oneshot};

use super::{Command, Refusal};
use crate::web::WebSettings;

/// Longest wait for an answer. Forming a group stops and starts instances.
const ANSWER: Duration = Duration::from_secs(60);

/// A question to the other side.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "ask")]
pub(super) enum Question {
    /// To the child: a credential for a device.
    Access { client: String },
    /// To the child: the devices it is set up for.
    Devices,
    /// To the child: choose the device of a slot.
    Assign {
        kind: DeviceKind,
        device: Option<String>,
    },
    /// To the main instance.
    Main { command: Command },
}

/// What the child tells about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Status {
    pub(super) port: u16,
    pub(super) busy: bool,
    pub(super) role: InstanceRole,
    pub(super) group: Option<String>,
}

/// Choices that hold for every instance on the computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Shared {
    /// Hash of the access password.
    pub(super) password: Option<String>,
    pub(super) web: WebSettings,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
enum Message {
    Question {
        id: u64,
        question: Question,
    },
    Answer {
        id: u64,
        #[serde(default)]
        value: Value,
        #[serde(default)]
        refusal: Option<Refusal>,
    },
    Status(Status),
    Shared(Shared),
}

/// What one side does with the messages of the other.
pub(super) trait Side: Send + Sync + 'static {
    fn answer(self: Arc<Self>, question: Question) -> BoxFuture<'static, Result<Value, Refusal>>;
    fn status(&self, _status: Status) {}
    fn shared(&self, _shared: Shared) {}
}

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, Refusal>>>>>;

/// The sending end of a line.
#[derive(Clone)]
pub(super) struct Line {
    out: mpsc::UnboundedSender<Message>,
    waiting: Waiting,
    next: Arc<AtomicU64>,
}

impl Line {
    /// Serve `reader` and `writer` until the other side closes them. The returned task ends then.
    /// Dropping every [`Line`] closes `writer`.
    pub(super) fn open(
        reader: impl AsyncRead + Send + Unpin + 'static,
        mut writer: impl AsyncWrite + Send + Unpin + 'static,
        side: Arc<dyn Side>,
    ) -> (Self, tokio::task::JoinHandle<()>) {
        let (out, mut outgoing) = mpsc::unbounded_channel::<Message>();
        let waiting = Waiting::default();
        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                let Ok(mut line) = serde_json::to_vec(&message) else {
                    continue;
                };
                line.push(b'\n');
                if writer.write_all(&line).await.is_err() || writer.flush().await.is_err() {
                    break;
                }
            }
        });
        let answers = out.downgrade();
        let asked = waiting.clone();
        let task = tokio::spawn(async move {
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                // The program may print other lines, too.
                let Ok(message) = serde_json::from_str(&line) else {
                    continue;
                };
                match message {
                    Message::Question { id, question } => {
                        let (side, answers) = (side.clone(), answers.clone());
                        tokio::spawn(async move {
                            let (value, refusal) = match side.answer(question).await {
                                Ok(value) => (value, None),
                                Err(refusal) => (Value::Null, Some(refusal)),
                            };
                            if let Some(out) = answers.upgrade() {
                                let _ = out.send(Message::Answer { id, value, refusal });
                            }
                        });
                    }
                    Message::Answer { id, value, refusal } => {
                        if let Some(waiting) = asked.lock().remove(&id) {
                            let _ = waiting.send(refusal.map_or(Ok(value), Err));
                        }
                    }
                    Message::Status(status) => side.status(status),
                    Message::Shared(shared) => side.shared(shared),
                }
            }
            asked.lock().clear();
        });
        let line = Self {
            out,
            waiting,
            next: Arc::default(),
        };
        (line, task)
    }

    /// Ask the other side.
    pub(super) async fn ask(&self, question: Question) -> Result<Value, Refusal> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = oneshot::channel();
        self.waiting.lock().insert(id, answer);
        if self.out.send(Message::Question { id, question }).is_err() {
            self.waiting.lock().remove(&id);
            return Err(Refusal::unreachable());
        }
        let result = tokio::time::timeout(ANSWER, answered).await;
        self.waiting.lock().remove(&id);
        match result {
            Ok(Ok(answer)) => answer,
            _ => Err(Refusal::unreachable()),
        }
    }

    pub(super) fn tell_status(&self, status: Status) {
        let _ = self.out.send(Message::Status(status));
    }

    pub(super) fn tell_shared(&self, shared: Shared) {
        let _ = self.out.send(Message::Shared(shared));
    }
}
