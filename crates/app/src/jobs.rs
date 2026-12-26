// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Jobs engine: long-running operations with progress, cancellation and atomic
//! device-resource claims (API.md §6, ARCHITECTURE §3.4).
//!
//! A job claims a set of [`ResourceId`]s at spawn time. A conflicting claim fails with
//! [`JobError::ResourceBusy`] (HTTP 409) unless the new job sets `preempt`, in which case the
//! blockers are cancelled and the new job stays `Queued` until they have finished (at most
//! [`PREEMPT_WAIT`]).
//!
//! Cancellation is cooperative: the job body must observe [`JobCtx::token`].

use ferrosky_core::{CancellationToken, bus::Emitter, clock::Clock, error::ErrorKind};
use jiff::Timestamp;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use uuid::Uuid;

/// How long a preempting job waits for the cancelled blockers to finish.
pub const PREEMPT_WAIT: Duration = Duration::from_secs(10);

/// Minimum spacing between `Progress` events of one job (4 Hz).
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// A claimable device resource (`"camera"`, `"guideCamera"`, `"mount"`, `"focuser"`, ...).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ResourceId(pub &'static str);

/// Description of a job to spawn.
#[derive(Clone, Debug)]
pub struct JobSpec {
    /// Job kind (`"capture"`, `"slew"`, ...).
    pub kind: &'static str,
    /// Resources the job claims for its whole lifetime.
    pub resources: Vec<ResourceId>,
    /// Cancel conflicting jobs instead of failing.
    pub preempt: bool,
}

/// Progress of a job.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JobProgressData {
    /// Completion fraction in `0..=1`, if known.
    pub fraction: Option<f64>,
    /// Human-readable status.
    pub message: Option<String>,
    /// Kind-specific structured status (for example the live flat run status).
    pub detail: Option<serde_json::Value>,
}

/// Handle given to a running job body.
pub struct JobCtx {
    /// Job id.
    pub id: Uuid,
    /// Cancellation token; cancelled by [`JobManager::cancel`] or preemption.
    pub token: CancellationToken,
    progress: watch::Sender<JobProgressData>,
    kind: &'static str,
    events: Emitter<JobEvent>,
    last_emit: Mutex<Option<Instant>>,
}

impl JobCtx {
    /// Report progress. The latest value is always visible in snapshots; `Progress` events are
    /// throttled to 4 Hz (completion, `fraction == 1.0`, is never throttled).
    pub fn progress(&self, fraction: Option<f64>, message: Option<&str>) {
        self.publish(JobProgressData {
            fraction: fraction.map(|f| f.clamp(0.0, 1.0)),
            message: message.map(str::to_owned),
            detail: None,
        });
    }

    /// Report progress with a kind-specific structured `detail`, under the same throttling
    /// as [`JobCtx::progress`].
    pub fn progress_detail(
        &self,
        fraction: Option<f64>,
        message: Option<&str>,
        detail: serde_json::Value,
    ) {
        self.publish(JobProgressData {
            fraction: fraction.map(|f| f.clamp(0.0, 1.0)),
            message: message.map(str::to_owned),
            detail: Some(detail),
        });
    }

    fn publish(&self, data: JobProgressData) {
        self.progress.send_replace(data.clone());
        let now = Instant::now();
        let mut last = self.last_emit.lock();
        let due = last.is_none_or(|t| now.duration_since(t) >= PROGRESS_INTERVAL);
        if due || data.fraction == Some(1.0) {
            *last = Some(now);
            drop(last);
            self.events.emit(JobEvent::Progress {
                id: self.id,
                kind: self.kind,
                progress: data,
            });
        }
    }
}

/// `extra` key that carries the stable reason id of a failed job (see `Problem::reason`).
pub const REASON_KEY: &str = "reason";
/// `extra` key that carries the reason arguments (a JSON object of strings).
pub const REASON_ARGS_KEY: &str = "reasonArgs";

/// How a job ended.
#[derive(Clone, Debug)]
pub enum JobOutcome {
    /// Completed; the value is the job result.
    Succeeded(serde_json::Value),
    /// Failed.
    Failed {
        /// Error category.
        kind: ErrorKind,
        /// Message.
        message: String,
        /// Extra problem-details members.
        extra: serde_json::Map<String, serde_json::Value>,
    },
    /// Cancelled.
    Cancelled,
}

impl JobOutcome {
    /// Attach a stable reason id and named arguments to a failed outcome; other outcomes are
    /// returned unchanged. The job mapping turns them into `Problem::reason` / `reasonArgs`.
    #[must_use]
    pub fn with_reason(
        mut self,
        id: &str,
        args: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        if let Self::Failed { extra, .. } = &mut self {
            extra.insert(REASON_KEY.into(), serde_json::Value::String(id.to_owned()));
            let args: serde_json::Map<String, serde_json::Value> = args
                .into_iter()
                .map(|(name, value)| (name, serde_json::Value::String(value)))
                .collect();
            if !args.is_empty() {
                extra.insert(REASON_ARGS_KEY.into(), serde_json::Value::Object(args));
            }
        }
        self
    }
}

/// Job lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobStateKind {
    /// Waiting for preempted blockers to finish.
    Queued,
    /// Running.
    Running,
    /// Finished successfully.
    Succeeded,
    /// Finished with an error.
    Failed,
    /// Cancelled.
    Cancelled,
}

impl JobStateKind {
    /// True for terminal states.
    #[must_use]
    pub fn is_finished(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }
}

/// Point-in-time view of a job.
#[derive(Clone, Debug)]
pub struct JobSnapshot {
    /// Job id.
    pub id: Uuid,
    /// Kind.
    pub kind: &'static str,
    /// State.
    pub state: JobStateKind,
    /// Latest progress.
    pub progress: JobProgressData,
    /// Claimed resources.
    pub resources: Vec<ResourceId>,
    /// Creation time.
    pub created_at: Timestamp,
    /// Start time (None while queued).
    pub started_at: Option<Timestamp>,
    /// Finish time.
    pub finished_at: Option<Timestamp>,
    /// Outcome once finished.
    pub outcome: Option<JobOutcome>,
}

/// Job lifecycle event.
#[derive(Clone, Debug)]
pub enum JobEvent {
    /// A job was created.
    Created(JobSnapshot),
    /// Progress update (throttled).
    Progress {
        /// Job id.
        id: Uuid,
        /// Job kind.
        kind: &'static str,
        /// Progress.
        progress: JobProgressData,
    },
    /// A job reached a terminal state.
    Finished(JobSnapshot),
}

/// Errors from [`JobManager::spawn`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobError {
    /// An idle desktop daemon has started shutting down.
    #[error("daemon shutdown already requested")]
    ShuttingDown,
    /// A needed resource is held by another job (`409 resource-busy`).
    #[error("resource {} is busy: {blocking_kind} is running (job {blocking_job})", resource.0)]
    ResourceBusy {
        /// The contested resource.
        resource: ResourceId,
        /// The job holding it.
        blocking_job: Uuid,
        /// Kind of that job, for example `camera.capture`.
        blocking_kind: &'static str,
    },
    /// The mount (or guider) is a read-only mirror or was opened read-only (`409
    /// peer-read-only`). Nothing was started.
    #[error("the device is read-only on this instance")]
    PeerReadOnly {
        /// Instance name of the group leader the device belongs to, when known.
        leader: Option<String>,
        /// The refusal is of connecting a writable mount on a follower (reason
        /// `follower-mount-must-be-read-only`) instead of a write to a read-only device.
        connect: bool,
    },
}

struct Entry {
    snap: JobSnapshot,
    token: CancellationToken,
    progress_rx: watch::Receiver<JobProgressData>,
    done: watch::Receiver<bool>,
    order: u64,
    finish_order: u64,
}

#[derive(Default)]
struct State {
    jobs: HashMap<Uuid, Entry>,
    holders: HashMap<ResourceId, Uuid>,
    next_order: u64,
    closed: bool,
}

struct Inner {
    events: Emitter<JobEvent>,
    clock: Arc<dyn Clock>,
    retention: Duration,
    max_finished: usize,
    state: Mutex<State>,
}

impl Inner {
    fn snapshot(e: &Entry) -> JobSnapshot {
        let mut s = e.snap.clone();
        s.progress = e.progress_rx.borrow().clone();
        s
    }

    /// Drop finished jobs older than the retention window or beyond `max_finished`.
    fn prune(&self, st: &mut State) {
        let now = self.clock.now();
        if let Ok(cutoff) = now.checked_sub(self.retention) {
            st.jobs
                .retain(|_, e| e.snap.finished_at.is_none_or(|t| t > cutoff));
        }
        let mut finished: Vec<(u64, Uuid)> = st
            .jobs
            .iter()
            .filter(|(_, e)| e.snap.state.is_finished())
            .map(|(id, e)| (e.finish_order, *id))
            .collect();
        if finished.len() > self.max_finished {
            finished.sort_unstable();
            let excess = finished.len() - self.max_finished;
            for (_, id) in finished.into_iter().take(excess) {
                st.jobs.remove(&id);
            }
        }
    }

    fn mark_running(&self, id: Uuid) {
        let snap = {
            let mut st = self.state.lock();
            let Some(e) = st.jobs.get_mut(&id) else {
                return;
            };
            e.snap.state = JobStateKind::Running;
            e.snap.started_at = Some(self.clock.now());
            Self::snapshot(e)
        };
        self.events.emit(JobEvent::Progress {
            id,
            kind: snap.kind,
            progress: snap.progress,
        });
    }

    fn finish(&self, id: Uuid, outcome: JobOutcome) {
        let snap = {
            let mut st = self.state.lock();
            let now = self.clock.now();
            let Some(e) = st.jobs.get_mut(&id) else {
                return;
            };
            e.snap.state = match &outcome {
                JobOutcome::Succeeded(_) => JobStateKind::Succeeded,
                JobOutcome::Failed { .. } => JobStateKind::Failed,
                JobOutcome::Cancelled => JobStateKind::Cancelled,
            };
            e.snap.finished_at = Some(now);
            e.snap.outcome = Some(outcome);
            let order = st.next_order;
            st.next_order += 1;
            let e = st.jobs.get_mut(&id).expect("present");
            e.finish_order = order;
            let snap = Self::snapshot(e);
            st.holders.retain(|_, h| *h != id);
            self.prune(&mut st);
            snap
        };
        self.events.emit(JobEvent::Finished(snap));
    }
}

/// Runs jobs, enforces resource claims and keeps a bounded history of finished jobs.
#[derive(Clone)]
pub struct JobManager {
    inner: Arc<Inner>,
}

impl JobManager {
    /// Create a manager. Finished jobs are kept for `retention` (default 1 h) and at most
    /// `max_finished` (default 500) of them.
    #[must_use]
    pub fn new(
        events: Emitter<JobEvent>,
        clock: Arc<dyn Clock>,
        retention: Duration,
        max_finished: usize,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                events,
                clock,
                retention,
                max_finished,
                state: Mutex::new(State::default()),
            }),
        }
    }

    /// Start a job. Resource claims are atomic: either all are taken or none.
    ///
    /// Must be called within a tokio runtime. With `spec.preempt`, conflicting jobs are
    /// cancelled and the new job is returned `Queued`; it starts once they have finished (it
    /// fails with `ErrorKind::Timeout` if they do not within [`PREEMPT_WAIT`]).
    pub fn spawn<F>(
        &self,
        spec: JobSpec,
        f: impl FnOnce(JobCtx) -> F + Send + 'static,
    ) -> Result<JobSnapshot, JobError>
    where
        F: Future<Output = JobOutcome> + Send + 'static,
    {
        self.spawn_matching(spec, None, f)
    }

    /// When preempting, restrict the blocker kinds to the given kind if one is supplied.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn spawn_matching<F>(
        &self,
        spec: JobSpec,
        preempt_kind: Option<&str>,
        f: impl FnOnce(JobCtx) -> F + Send + 'static,
    ) -> Result<JobSnapshot, JobError>
    where
        F: Future<Output = JobOutcome> + Send + 'static,
    {
        let mut resources: Vec<ResourceId> = Vec::with_capacity(spec.resources.len());
        for r in spec.resources {
            if !resources.contains(&r) {
                resources.push(r);
            }
        }
        let id = Uuid::now_v7();
        let token = CancellationToken::new();
        let (progress_tx, progress_rx) = watch::channel(JobProgressData::default());
        let (done_tx, done_rx) = watch::channel(false);
        let mut waits: Vec<watch::Receiver<bool>> = Vec::new();

        let snap = {
            let mut st = self.inner.state.lock();
            if st.closed {
                return Err(JobError::ShuttingDown);
            }
            self.inner.prune(&mut st);
            let mut blockers: Vec<Uuid> = Vec::new();
            for r in &resources {
                if let Some(&h) = st.holders.get(r) {
                    if !spec.preempt
                        || preempt_kind.is_some_and(|kind| {
                            st.jobs.get(&h).is_none_or(|entry| entry.snap.kind != kind)
                        })
                    {
                        return Err(JobError::ResourceBusy {
                            resource: r.clone(),
                            blocking_job: h,
                            blocking_kind: st.jobs.get(&h).map_or("a job", |e| e.snap.kind),
                        });
                    }
                    if !blockers.contains(&h) {
                        blockers.push(h);
                    }
                }
            }
            for b in &blockers {
                if let Some(e) = st.jobs.get(b) {
                    e.token.cancel();
                    waits.push(e.done.clone());
                }
            }
            for r in &resources {
                st.holders.insert(r.clone(), id);
            }
            let now = self.inner.clock.now();
            let queued = !waits.is_empty();
            let order = st.next_order;
            st.next_order += 1;
            let snap = JobSnapshot {
                id,
                kind: spec.kind,
                state: if queued {
                    JobStateKind::Queued
                } else {
                    JobStateKind::Running
                },
                progress: JobProgressData::default(),
                resources,
                created_at: now,
                started_at: (!queued).then_some(now),
                finished_at: None,
                outcome: None,
            };
            st.jobs.insert(
                id,
                Entry {
                    snap: snap.clone(),
                    token: token.clone(),
                    progress_rx,
                    done: done_rx,
                    order,
                    finish_order: 0,
                },
            );
            snap
        };
        self.inner.events.emit(JobEvent::Created(snap.clone()));

        let inner = self.inner.clone();
        let ctx = JobCtx {
            id,
            token: token.clone(),
            progress: progress_tx,
            kind: spec.kind,
            events: inner.events.clone(),
            last_emit: Mutex::new(None),
        };
        tokio::spawn(async move {
            if !waits.is_empty() {
                let all = async {
                    for mut rx in waits {
                        let _ = rx.wait_for(|d| *d).await;
                    }
                };
                if tokio::time::timeout(PREEMPT_WAIT, all).await.is_err() {
                    inner.finish(
                        id,
                        JobOutcome::Failed {
                            kind: ErrorKind::Timeout,
                            message: "preempted job did not stop in time".to_owned(),
                            extra: serde_json::Map::new(),
                        },
                    );
                    let _ = done_tx.send(true);
                    return;
                }
                if token.is_cancelled() {
                    inner.finish(id, JobOutcome::Cancelled);
                    let _ = done_tx.send(true);
                    return;
                }
                inner.mark_running(id);
            }
            let outcome = match tokio::spawn(f(ctx)).await {
                Ok(o) => o,
                Err(e) if e.is_cancelled() => JobOutcome::Cancelled,
                Err(_) => JobOutcome::Failed {
                    kind: ErrorKind::Internal,
                    message: "job panicked".to_owned(),
                    extra: serde_json::Map::new(),
                },
            };
            inner.finish(id, outcome);
            let _ = done_tx.send(true);
        });
        Ok(snap)
    }

    /// Close admission atomically if all jobs have finished.
    pub(crate) fn close_if_idle(&self) -> bool {
        let mut st = self.inner.state.lock();
        if st
            .jobs
            .values()
            .any(|entry| !entry.snap.state.is_finished())
        {
            return false;
        }
        st.closed = true;
        true
    }

    /// Snapshot of one job (None if unknown or pruned).
    #[must_use]
    pub fn get(&self, id: Uuid) -> Option<JobSnapshot> {
        let mut st = self.inner.state.lock();
        self.inner.prune(&mut st);
        st.jobs.get(&id).map(Inner::snapshot)
    }

    /// Jobs, newest first, optionally filtered by state and kind.
    #[must_use]
    pub fn list(&self, state: Option<JobStateKind>, kind: Option<&str>) -> Vec<JobSnapshot> {
        let mut st = self.inner.state.lock();
        self.inner.prune(&mut st);
        let mut v: Vec<(&Entry, JobSnapshot)> = st
            .jobs
            .values()
            .filter(|e| state.is_none_or(|s| e.snap.state == s))
            .filter(|e| kind.is_none_or(|k| e.snap.kind == k))
            .map(|e| (e, Inner::snapshot(e)))
            .collect();
        v.sort_by_key(|(e, _)| std::cmp::Reverse(e.order));
        v.into_iter().map(|(_, s)| s).collect()
    }

    /// Request cancellation. Returns the current snapshot (the job finishes asynchronously).
    #[must_use]
    pub fn cancel(&self, id: Uuid) -> Option<JobSnapshot> {
        let st = self.inner.state.lock();
        let e = st.jobs.get(&id)?;
        if !e.snap.state.is_finished() {
            e.token.cancel();
        }
        Some(Inner::snapshot(e))
    }

    /// Wait until the job finishes or `max` elapses; returns the current snapshot either way.
    pub async fn wait(&self, id: Uuid, max: Duration) -> Option<JobSnapshot> {
        let mut rx = self.inner.state.lock().jobs.get(&id)?.done.clone();
        let _ = tokio::time::timeout(max, rx.wait_for(|d| *d)).await;
        self.get(id)
    }

    /// The job currently holding `r`.
    #[must_use]
    pub fn holder(&self, r: &ResourceId) -> Option<Uuid> {
        self.inner.state.lock().holders.get(r).copied()
    }

    /// Cancel every unfinished job and wait up to `wait` for them to stop.
    pub async fn cancel_all(&self, wait: Duration) {
        let rxs: Vec<watch::Receiver<bool>> = {
            let st = self.inner.state.lock();
            st.jobs
                .values()
                .filter(|e| !e.snap.state.is_finished())
                .map(|e| {
                    e.token.cancel();
                    e.done.clone()
                })
                .collect()
        };
        let all = async {
            for mut rx in rxs {
                let _ = rx.wait_for(|d| *d).await;
            }
        };
        let _ = tokio::time::timeout(wait, all).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::clock::ManualClock;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn mgr_with(
        clock: Arc<ManualClock>,
        retention: Duration,
        max: usize,
    ) -> (JobManager, Arc<Mutex<Vec<JobEvent>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        let m = JobManager::new(
            Emitter::from_fn(move |e| l.lock().push(e)),
            clock,
            retention,
            max,
        );
        (m, log)
    }

    fn mgr() -> (JobManager, Arc<Mutex<Vec<JobEvent>>>) {
        mgr_with(
            Arc::new(ManualClock::default()),
            Duration::from_secs(3600),
            500,
        )
    }

    fn spec(res: &[&'static str], preempt: bool) -> JobSpec {
        JobSpec {
            kind: "test",
            resources: res.iter().map(|r| ResourceId(r)).collect(),
            preempt,
        }
    }

    /// Job that runs until cancelled.
    async fn until_cancelled(ctx: JobCtx) -> JobOutcome {
        ctx.token.cancelled().await;
        JobOutcome::Cancelled
    }

    #[tokio::test]
    async fn conflict_returns_resource_busy_with_blocker() {
        let (m, _) = mgr();
        let a = m
            .spawn(spec(&["camera", "mount"], false), until_cancelled)
            .unwrap();
        assert_eq!(m.holder(&ResourceId("mount")), Some(a.id));
        let err = m.spawn(spec(&["focuser", "mount"], false), until_cancelled);
        assert_eq!(
            err.unwrap_err(),
            JobError::ResourceBusy {
                resource: ResourceId("mount"),
                blocking_job: a.id,
                blocking_kind: a.kind,
            }
        );
        // atomic: the failed claim must not have taken the free resource
        assert_eq!(m.holder(&ResourceId("focuser")), None);
        // disjoint resources are fine
        m.spawn(spec(&["focuser"], false), until_cancelled).unwrap();
        m.cancel_all(Duration::from_secs(2)).await;
        assert_eq!(m.holder(&ResourceId("mount")), None);
    }

    #[tokio::test]
    async fn preempt_cancels_blocker_then_starts() {
        let (m, _) = mgr();
        let a_cancelled = Arc::new(AtomicBool::new(false));
        let flag = a_cancelled.clone();
        let a = m
            .spawn(spec(&["camera"], false), move |ctx| async move {
                ctx.token.cancelled().await;
                tokio::time::sleep(Duration::from_millis(50)).await;
                flag.store(true, Ordering::SeqCst);
                JobOutcome::Cancelled
            })
            .unwrap();
        let seen = Arc::new(AtomicBool::new(false));
        let s2 = seen.clone();
        let a2 = a_cancelled.clone();
        let b = m
            .spawn(spec(&["camera"], true), move |_ctx| async move {
                s2.store(a2.load(Ordering::SeqCst), Ordering::SeqCst);
                JobOutcome::Succeeded(serde_json::json!(1))
            })
            .unwrap();
        assert_eq!(b.state, JobStateKind::Queued);
        assert_eq!(m.holder(&ResourceId("camera")), Some(b.id));
        let b = m.wait(b.id, Duration::from_secs(5)).await.unwrap();
        assert_eq!(b.state, JobStateKind::Succeeded);
        assert!(seen.load(Ordering::SeqCst), "B started before A finished");
        assert_eq!(m.get(a.id).unwrap().state, JobStateKind::Cancelled);
        assert_eq!(m.holder(&ResourceId("camera")), None);
    }

    #[tokio::test]
    #[allow(clippy::similar_names, clippy::many_single_char_names)]
    async fn wait_returns_early_and_on_timeout() {
        let (m, _) = mgr();
        let j = m
            .spawn(spec(&[], false), |_| async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                JobOutcome::Succeeded(serde_json::Value::Null)
            })
            .unwrap();
        let t = Instant::now();
        let s = m.wait(j.id, Duration::from_secs(10)).await.unwrap();
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(s.state, JobStateKind::Succeeded);
        assert!(s.started_at.is_some() && s.finished_at.is_some());

        let k = m.spawn(spec(&[], false), until_cancelled).unwrap();
        let s = m.wait(k.id, Duration::from_millis(30)).await.unwrap();
        assert_eq!(s.state, JobStateKind::Running);
        assert!(m.cancel(k.id).is_some());
        let s = m.wait(k.id, Duration::from_secs(5)).await.unwrap();
        assert_eq!(s.state, JobStateKind::Cancelled);
        assert!(
            m.wait(Uuid::new_v4(), Duration::from_millis(1))
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn retention_prunes_by_age_and_count() {
        let clock = Arc::new(ManualClock::default());
        let (m, _) = mgr_with(clock.clone(), Duration::from_secs(3600), 2);
        let mut ids = Vec::new();
        for _ in 0..4 {
            let j = m
                .spawn(spec(&[], false), |_| async {
                    JobOutcome::Succeeded(serde_json::Value::Null)
                })
                .unwrap();
            m.wait(j.id, Duration::from_secs(2)).await;
            ids.push(j.id);
        }
        let l = m.list(None, None);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].id, ids[3], "newest first");
        assert_eq!(l[1].id, ids[2]);
        assert!(m.get(ids[0]).is_none());
        clock.advance(Duration::from_secs(7200));
        assert!(m.list(None, None).is_empty());
    }

    #[tokio::test]
    async fn list_filters() {
        let (m, _) = mgr();
        let r = m.spawn(spec(&[], false), until_cancelled).unwrap();
        let d = m
            .spawn(spec(&[], false), |_| async { JobOutcome::Cancelled })
            .unwrap();
        m.wait(d.id, Duration::from_secs(2)).await;
        assert_eq!(m.list(Some(JobStateKind::Running), None).len(), 1);
        assert_eq!(m.list(Some(JobStateKind::Cancelled), Some("test")).len(), 1);
        assert!(m.list(None, Some("other")).is_empty());
        let _ = m.cancel(r.id);
    }

    #[tokio::test]
    async fn events_progress_throttle_and_panic() {
        let (m, log) = mgr();
        let j = m
            .spawn(spec(&["camera"], false), |ctx| async move {
                for i in 0..100 {
                    ctx.progress(Some(f64::from(i) / 100.0), Some("x"));
                }
                JobOutcome::Succeeded(serde_json::json!({"ok": true}))
            })
            .unwrap();
        let s = m.wait(j.id, Duration::from_secs(2)).await.unwrap();
        assert_eq!(s.progress.fraction, Some(0.99));
        {
            let log = log.lock();
            assert!(matches!(log.first(), Some(JobEvent::Created(_))));
            assert!(matches!(log.last(), Some(JobEvent::Finished(_))));
            let n = log
                .iter()
                .filter(|e| matches!(e, JobEvent::Progress { .. }))
                .count();
            assert!((1..=3).contains(&n), "progress events: {n}");
        }

        let p = m
            .spawn(spec(&["camera"], false), |_| async {
                panic!("boom");
                #[allow(unreachable_code)]
                JobOutcome::Cancelled
            })
            .unwrap();
        let s = m.wait(p.id, Duration::from_secs(2)).await.unwrap();
        assert_eq!(s.state, JobStateKind::Failed);
        assert!(matches!(
            s.outcome,
            Some(JobOutcome::Failed {
                kind: ErrorKind::Internal,
                ..
            })
        ));
        assert_eq!(m.holder(&ResourceId("camera")), None);
    }
}
