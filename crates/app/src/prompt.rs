// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Non-blocking operator prompts answered through the API (ARCHITECTURE §3.4).
//!
//! The core never blocks on a UI: a prompt is opened, announced as an event, and resolved by
//! an answer, a timeout (safe default) or cancellation of the asking operation.

use crate::plugins::PermissionRequest;
use ferrosky_core::{CancellationToken, bus::Emitter, clock::Clock};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

/// What kind of operator interaction is requested.
#[derive(Clone, Debug, PartialEq)]
pub enum PromptKind {
    /// Yes/no style confirmation.
    Confirm,
    /// Pick one of `options`.
    Choice,
    /// Manually change the filter to `filter`.
    ManualFilterChange {
        /// Target filter name.
        filter: String,
    },
    /// Manually rotate to `target_deg`.
    ManualRotator {
        /// Target angle in degrees.
        target_deg: f64,
        /// How far to turn, at most half a turn; clockwise is positive.
        turn_deg: f64,
    },
    /// Put on, take off or confirm the telescope cover or a manual flat panel.
    FlatCover,
    /// Grant the permissions a plugin asks for. Only an admin may answer it, as only an admin may
    /// install plugins; on the wire it is a `confirm` prompt.
    PluginPermissions(Box<PermissionRequest>),
}

/// How [`PromptService::ask_detailed`] resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptResolution {
    /// The operator chose this option.
    Answered(usize),
    /// Nobody answered in time; the default option applies.
    TimedOut,
    /// The asking operation was cancelled.
    Cancelled,
}

/// An open (or just closed) prompt.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    /// Prompt id.
    pub id: Uuid,
    /// Kind.
    pub kind: PromptKind,
    /// Short title.
    pub title: String,
    /// Longer message.
    pub message: String,
    /// Selectable options.
    pub options: Vec<String>,
    /// Index of the option used on timeout/cancel.
    pub default_option: usize,
    /// When the prompt times out.
    pub expires_at: jiff::Timestamp,
}

/// Prompt lifecycle event.
#[derive(Clone, Debug)]
pub enum PromptEvent {
    /// A prompt was opened.
    Opened(Prompt),
    /// A prompt was resolved.
    Closed {
        /// The prompt.
        prompt: Prompt,
        /// Chosen option index.
        answer: usize,
        /// True when the default was applied because the timeout elapsed.
        by_timeout: bool,
        /// True when the requester cancelled the prompt.
        cancelled: bool,
    },
}

/// Errors from [`PromptService::answer`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PromptError {
    /// No open prompt with that id (never existed, already answered or timed out).
    #[error("prompt {0} not found")]
    NotFound(Uuid),
    /// Option index out of range.
    #[error("option {option} out of range (0..{len})")]
    InvalidOption {
        /// Offered index.
        option: usize,
        /// Number of options.
        len: usize,
    },
}

struct Pending {
    prompt: Prompt,
    tx: oneshot::Sender<usize>,
}

/// Registry of open prompts.
pub struct PromptService {
    events: Emitter<PromptEvent>,
    clock: Arc<dyn Clock>,
    open: Mutex<HashMap<Uuid, Pending>>,
}

impl PromptService {
    /// Create a service emitting lifecycle events to `events`.
    #[must_use]
    pub fn new(events: Emitter<PromptEvent>, clock: Arc<dyn Clock>) -> Self {
        Self {
            events,
            clock,
            open: Mutex::new(HashMap::new()),
        }
    }

    /// Open a prompt and wait for the answer. Resolves to `default_option` on timeout or when
    /// `ct` is cancelled.
    #[allow(clippy::too_many_arguments)]
    pub async fn ask(
        &self,
        kind: PromptKind,
        title: &str,
        message: &str,
        options: Vec<String>,
        default_option: usize,
        timeout: Duration,
        ct: &CancellationToken,
    ) -> usize {
        let default_option = default_option.min(options.len().saturating_sub(1));
        match self
            .ask_detailed(
                kind,
                title,
                message,
                options,
                default_option,
                timeout,
                ct,
                |_| {},
            )
            .await
        {
            PromptResolution::Answered(option) => option,
            PromptResolution::TimedOut | PromptResolution::Cancelled => default_option,
        }
    }

    /// Open a prompt and report whether it was answered, timed out or cancelled.
    /// `on_open` sees the prompt (and its id) once it is open, before the wait starts.
    #[allow(clippy::too_many_arguments)]
    pub async fn ask_detailed(
        &self,
        kind: PromptKind,
        title: &str,
        message: &str,
        options: Vec<String>,
        default_option: usize,
        timeout: Duration,
        ct: &CancellationToken,
        on_open: impl FnOnce(&Prompt),
    ) -> PromptResolution {
        let default_option = default_option.min(options.len().saturating_sub(1));
        let now = self.clock.now();
        let prompt = Prompt {
            id: Uuid::now_v7(),
            kind,
            title: title.to_owned(),
            message: message.to_owned(),
            options,
            default_option,
            expires_at: now.checked_add(timeout).unwrap_or(now),
        };
        let (tx, mut rx) = oneshot::channel();
        self.open.lock().insert(
            prompt.id,
            Pending {
                prompt: prompt.clone(),
                tx,
            },
        );
        self.events.emit(PromptEvent::Opened(prompt.clone()));
        on_open(&prompt);

        let answered =
            |r: Result<usize, _>| r.map_or(PromptResolution::Cancelled, PromptResolution::Answered);
        let by_timeout = tokio::select! {
            r = &mut rx => return answered(r),
            () = tokio::time::sleep(timeout) => true,
            () = ct.cancelled() => false,
        };
        // Timed out or cancelled: remove unless an answer raced in.
        if self.open.lock().remove(&prompt.id).is_none() {
            return answered(rx.await);
        }
        self.events.emit(PromptEvent::Closed {
            prompt,
            answer: default_option,
            by_timeout,
            cancelled: !by_timeout,
        });
        if by_timeout {
            PromptResolution::TimedOut
        } else {
            PromptResolution::Cancelled
        }
    }

    /// The open prompt with this id.
    #[must_use]
    pub fn get(&self, id: Uuid) -> Option<Prompt> {
        self.open.lock().get(&id).map(|p| p.prompt.clone())
    }

    /// Answer an open prompt.
    pub fn answer(&self, id: Uuid, option: usize) -> Result<Prompt, PromptError> {
        let mut g = self.open.lock();
        let len = g
            .get(&id)
            .ok_or(PromptError::NotFound(id))?
            .prompt
            .options
            .len();
        if option >= len {
            return Err(PromptError::InvalidOption { option, len });
        }
        let Some(p) = g.remove(&id) else {
            return Err(PromptError::NotFound(id));
        };
        drop(g);
        self.events.emit(PromptEvent::Closed {
            prompt: p.prompt.clone(),
            answer: option,
            by_timeout: false,
            cancelled: false,
        });
        // The asker may have gone away; the answer is still recorded as closed.
        let _ = p.tx.send(option);
        Ok(p.prompt)
    }

    /// Currently open prompts, earliest expiry first.
    #[must_use]
    pub fn open(&self) -> Vec<Prompt> {
        let mut v: Vec<Prompt> = self
            .open
            .lock()
            .values()
            .map(|p| p.prompt.clone())
            .collect();
        v.sort_by_key(|p| (p.expires_at, p.id));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::clock::ManualClock;

    fn svc() -> (Arc<PromptService>, Arc<Mutex<Vec<PromptEvent>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        let s = PromptService::new(
            Emitter::from_fn(move |e| l.lock().push(e)),
            Arc::new(ManualClock::default()),
        );
        (Arc::new(s), log)
    }

    fn opts() -> Vec<String> {
        vec!["No".into(), "Yes".into()]
    }

    async fn wait_open(s: &PromptService) -> Prompt {
        for _ in 0..200 {
            if let Some(p) = s.open().into_iter().next() {
                return p;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("prompt never opened");
    }

    #[tokio::test]
    async fn timeout_returns_default_and_emits_closed() {
        let (s, log) = svc();
        let a = s
            .ask(
                PromptKind::Confirm,
                "t",
                "m",
                opts(),
                1,
                Duration::from_millis(30),
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(a, 1);
        assert_eq!(s.open().len(), 0);
        let log = log.lock();
        assert!(matches!(log[0], PromptEvent::Opened(_)));
        assert!(matches!(
            log[1],
            PromptEvent::Closed {
                answer: 1,
                by_timeout: true,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn answer_resolves_ask() {
        let (s, log) = svc();
        let s2 = s.clone();
        let h = tokio::spawn(async move {
            s2.ask(
                PromptKind::Choice,
                "t",
                "m",
                opts(),
                0,
                Duration::from_secs(30),
                &CancellationToken::new(),
            )
            .await
        });
        let p = wait_open(&s).await;
        assert_eq!(
            s.answer(p.id, 5),
            Err(PromptError::InvalidOption { option: 5, len: 2 })
        );
        assert_eq!(s.answer(p.id, 1).unwrap().id, p.id);
        assert_eq!(h.await.unwrap(), 1);
        assert_eq!(s.answer(p.id, 1), Err(PromptError::NotFound(p.id)));
        let log = log.lock();
        assert_eq!(log.len(), 2);
        assert!(matches!(
            log[1],
            PromptEvent::Closed {
                answer: 1,
                by_timeout: false,
                cancelled: false,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn cancellation_returns_default() {
        let (s, log) = svc();
        let ct = CancellationToken::new();
        let (s2, ct2) = (s.clone(), ct.clone());
        let h = tokio::spawn(async move {
            s2.ask(
                PromptKind::ManualRotator {
                    target_deg: 10.0,
                    turn_deg: 10.0,
                },
                "t",
                "m",
                opts(),
                0,
                Duration::from_secs(30),
                &ct2,
            )
            .await
        });
        wait_open(&s).await;
        ct.cancel();
        assert_eq!(h.await.unwrap(), 0);
        assert_eq!(s.open().len(), 0);
        assert!(matches!(
            log.lock()[1],
            PromptEvent::Closed {
                by_timeout: false,
                cancelled: true,
                ..
            }
        ));
    }
}
