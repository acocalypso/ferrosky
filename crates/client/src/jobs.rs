// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Job helpers: action posts, `Prefer: wait`, polling and results.

use crate::http::prefer_wait;
use crate::{Client, ClientError};
use ferrosky_proto::{CaptureRequest, Job, JobState, LiveViewRequest, PlateSolveRequest};
use reqwest::Method;
use reqwest::header::HeaderValue;
use serde::{Serialize, de::DeserializeOwned};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Longest single server-side wait used by [`Client::wait_job`].
const MAX_SERVER_WAIT: Duration = Duration::from_secs(30);
/// A wait answered faster than this is treated as "server ignored Prefer": back off.
const MIN_POLL: Duration = Duration::from_millis(200);

/// Decode a succeeded job's `result` as `T`.
///
/// A failed job yields its problem, a cancelled one [`ClientError::JobCancelled`], and a job
/// that has not finished [`ClientError::Decode`].
pub fn job_result<T: DeserializeOwned>(job: &Job) -> Result<T, ClientError> {
    match job.state {
        JobState::Succeeded => {
            let v = job.result.clone().unwrap_or(serde_json::Value::Null);
            serde_json::from_value(v).map_err(|e| ClientError::Decode(e.to_string()))
        }
        JobState::Failed => Err(job.error.clone().map_or_else(
            || ClientError::Decode(format!("job {} failed without an error", job.id)),
            ClientError::Problem,
        )),
        JobState::Cancelled => Err(ClientError::JobCancelled(job.id)),
        JobState::Queued | JobState::Running => Err(ClientError::Decode(format!(
            "job {} has not finished",
            job.id
        ))),
    }
}

impl Client {
    /// Read DSS2 inventory without fetching remote images.
    ///
    /// # Errors
    /// Returns transport and daemon errors.
    pub async fn survey_status(&self) -> Result<ferrosky_proto::SurveyStatus, ClientError> {
        self.get_json("/surveys/downloads").await
    }

    /// Start or resume the offline survey.
    ///
    /// # Errors
    /// Returns transport and daemon errors.
    pub async fn download_survey(&self, order: u8) -> Result<Job, ClientError> {
        self.send_json(
            Method::POST,
            "/surveys/downloads",
            &ferrosky_proto::SurveyDownload { order },
        )
        .await
    }

    /// Remove managed DSS2 files.
    ///
    /// # Errors
    /// Returns transport and daemon errors.
    pub async fn delete_survey(&self) -> Result<Job, ClientError> {
        self.send_json(Method::DELETE, "/surveys/downloads", &())
            .await
    }

    /// Start live view. Cancel the returned job to stop the camera loop.
    pub async fn start_live_view(&self, request: &LiveViewRequest) -> Result<Job, ClientError> {
        self.post_job("/imaging/live-view", request, None).await
    }

    /// Send a job-creating request (`200` finished job or `202` accepted job).
    pub(crate) async fn job_request<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: &B,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        let wait = wait.unwrap_or_default();
        let mut rb = self
            .req(
                method,
                path,
                Some(self.inner.timeout + wait.min(Duration::from_secs(60))),
            )?
            .json(body);
        if let Some(p) = prefer_wait(wait).and_then(|p| HeaderValue::from_str(&p).ok()) {
            rb = rb.header("Prefer", p);
        }
        Self::decode(self.send(rb).await?).await
    }

    /// `POST path` with a JSON body, expecting a job. Generic action helper: `path` is relative
    /// to `/api/v1` (e.g. `/devices/mount/slew`). With `wait`, sends `Prefer: wait=N` (capped
    /// at 60 s); a finished job comes back directly, otherwise the accepted (running) job.
    pub async fn post_job<B: Serialize + ?Sized>(
        &self,
        path: &str,
        body: &B,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.job_request(Method::POST, path, body, wait).await
    }

    /// `GET /jobs/{id}`.
    pub async fn job(&self, id: Uuid) -> Result<Job, ClientError> {
        self.get_json(&format!("/jobs/{id}")).await
    }

    /// Start a plate-solve job for a saved FITS capture.
    pub async fn plate_solve(
        &self,
        image_id: Uuid,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.plate_solve_request(
            &PlateSolveRequest {
                image_id,
                solver: None,
            },
            wait,
        )
        .await
    }

    /// Plate solvers that can solve now, in automatic order, without executable paths.
    pub async fn plate_solvers(&self) -> Result<Vec<ferrosky_proto::PlateSolver>, ClientError> {
        Ok(self.plate_solver_status().await?.configured)
    }

    /// `GET /platesolve/solvers`: available solvers and the Skyshot index state.
    pub async fn plate_solver_status(
        &self,
    ) -> Result<ferrosky_proto::PlateSolverStatus, ClientError> {
        self.get_json("/platesolve/solvers").await
    }

    /// `POST /platesolve/solvers/skyshot/install` (admin): start the
    /// `platesolve.skyshot.install` job that downloads and installs an index package. Follow it
    /// with [`Client::wait_job`] or `job.progress` events; cancel it with [`Client::cancel_job`].
    pub async fn install_skyshot_index(
        &self,
        package: ferrosky_proto::SolverPackageId,
    ) -> Result<Job, ClientError> {
        self.send_json(
            Method::POST,
            "/platesolve/solvers/skyshot/install",
            &ferrosky_proto::SolverInstallRequest { package },
        )
        .await
    }

    /// `DELETE /platesolve/solvers/skyshot/packages/{package}` (admin): remove an installed
    /// index package and any partial download of it.
    pub async fn remove_skyshot_index(
        &self,
        package: ferrosky_proto::SolverPackageId,
    ) -> Result<(), ClientError> {
        let rb = self.req(
            Method::DELETE,
            &format!("/platesolve/solvers/skyshot/packages/{}", package.as_str()),
            Some(self.inner.timeout),
        )?;
        self.send(rb).await?;
        Ok(())
    }

    /// `DELETE /jobs/{id}` (idempotent; the job reaches `cancelled` once the device aborted).
    pub async fn cancel_job(&self, id: Uuid) -> Result<Job, ClientError> {
        let rb = self.req(
            Method::DELETE,
            &format!("/jobs/{id}"),
            Some(self.inner.timeout),
        )?;
        Self::decode(self.send(rb).await?).await
    }

    async fn poll_job(&self, id: Uuid, wait: Duration) -> Result<Job, ClientError> {
        let mut rb = self.req(
            Method::GET,
            &format!("/jobs/{id}"),
            Some(self.inner.timeout + wait),
        )?;
        if let Some(p) = prefer_wait(wait).and_then(|p| HeaderValue::from_str(&p).ok()) {
            rb = rb.header("Prefer", p);
        }
        Self::decode(self.send(rb).await?).await
    }

    /// Wait until job `id` reaches a terminal state, using `Prefer: wait` long polls.
    ///
    /// Returns the terminal job whatever its outcome (see [`job_result`]); gives
    /// [`ClientError::Timeout`] when `timeout` elapses first.
    pub async fn wait_job(&self, id: Uuid, timeout: Duration) -> Result<Job, ClientError> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let started = Instant::now();
            let job = self.poll_job(id, remaining.min(MAX_SERVER_WAIT)).await?;
            if job.state.is_terminal() {
                return Ok(job);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ClientError::Timeout);
            }
            if started.elapsed() < MIN_POLL {
                tokio::time::sleep((MIN_POLL * 5 / 4).min(remaining)).await;
            }
        }
    }

    /// Post an action and drive it to completion: `post_job` with a server-side wait, then
    /// [`wait_job`](Self::wait_job) for the rest of `timeout`. Returns the succeeded job; failed
    /// and cancelled jobs become errors.
    pub async fn run_job<B: Serialize + ?Sized>(
        &self,
        path: &str,
        body: &B,
        timeout: Duration,
    ) -> Result<Job, ClientError> {
        let started = Instant::now();
        let job = self
            .post_job(path, body, Some(timeout.min(MAX_SERVER_WAIT)))
            .await?;
        self.finish(job, started, timeout).await
    }

    async fn finish(
        &self,
        mut job: Job,
        started: Instant,
        timeout: Duration,
    ) -> Result<Job, ClientError> {
        if !job.state.is_terminal() {
            let left = timeout.saturating_sub(started.elapsed());
            job = self.wait_job(job.id, left).await?;
        }
        job_result::<serde_json::Value>(&job)?;
        Ok(job)
    }

    /// `POST /imaging/captures`; with `wait`, `Prefer: wait=N` gives a synchronous capture.
    /// The succeeded job's result decodes as `CaptureResult` via [`job_result`].
    pub async fn capture(
        &self,
        req: &CaptureRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/imaging/captures", req, wait).await
    }

    /// Connect a device and wait for the connect job to succeed.
    pub async fn connect_and_wait(
        &self,
        kind: ferrosky_proto::DeviceKindDto,
        device_id: Option<&str>,
        timeout: Duration,
    ) -> Result<Job, ClientError> {
        let started = Instant::now();
        let job = self.connect(kind, device_id).await?;
        self.finish(job, started, timeout).await
    }
}
