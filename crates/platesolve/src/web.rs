// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in Astrometry.net Nova HTTPS solver.
//!
//! Protocol: <https://astrometry.net/doc/net/api.html>.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

use bytes::Bytes;
use futures::{StreamExt, future::BoxFuture, stream};
use reqwest::{Body, Client, RequestBuilder, Url, header, redirect};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt as _;
use tokio_util::{io::ReaderStream, sync::CancellationToken};
use uuid::Uuid;

use crate::{Backend, Solution, SolveError, SolveOptions, Solver, Wcs, WcsError, io_error, wcs};

const MAX_UPLOAD_BYTES: u64 = 512 * 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_PENDING_JOBS: usize = 64;
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Solver for an explicitly configured Astrometry.net-compatible HTTPS service.
///
/// Solving uploads the input FITS to the configured service and requests private results.
/// Cancelling stops the local operation. Nova may continue a previously submitted job.
pub struct WebSolver {
    base_url: Url,
    api_key: String,
    timeout: Duration,
    client: Client,
}

impl WebSolver {
    /// Configure a site-root HTTPS URL, API key, upload opt-in and overall timeout.
    ///
    /// # Errors
    ///
    /// Rejects absent consent, invalid credentials or URL, and a zero timeout.
    pub fn new(
        base_url: &str,
        api_key: String,
        allow_upload: bool,
        timeout: Duration,
    ) -> Result<Self, SolveError> {
        if !allow_upload {
            return Err(SolveError::InvalidRequest(
                "astrometry.net uploads must be explicitly enabled",
            ));
        }
        if api_key.is_empty()
            || api_key.len() > 1024
            || !api_key.bytes().all(|byte| byte.is_ascii_graphic())
            || timeout.is_zero()
        {
            return Err(SolveError::InvalidRequest(
                "invalid astrometry.net key or timeout",
            ));
        }
        let mut base_url = Url::parse(base_url)
            .map_err(|_| SolveError::InvalidRequest("invalid astrometry.net URL"))?;
        if base_url.scheme() != "https"
            || base_url.host_str().is_none()
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
        {
            return Err(SolveError::InvalidRequest(
                "astrometry.net requires a site-root HTTPS URL without credentials",
            ));
        }
        if !base_url.path().ends_with('/') {
            base_url.set_path(&format!("{}/", base_url.path()));
        }
        let client = Client::builder()
            .https_only(true)
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|_| SolveError::Web("client setup"))?;
        Ok(Self {
            base_url,
            api_key,
            timeout,
            client,
        })
    }

    fn url(&self, path: &str) -> Result<Url, SolveError> {
        self.base_url.join(path).map_err(|_| SolveError::Web("URL"))
    }

    async fn execute(&self, image: &Path, options: &SolveOptions) -> Result<Solution, SolveError> {
        crate::cli::validate(options)?;
        let image = image.to_owned();
        let (file, len, [width, height]) = tokio::task::spawn_blocking(move || open_image(&image))
            .await
            .map_err(|error| io_error("prepare web upload", std::io::Error::other(error)))??;
        let login_request = json!({ "apikey": &self.api_key }).to_string();
        let login: Login = json_response(
            self.client
                .post(self.url("api/login")?)
                .form(&[("request-json", login_request)]),
            "login",
        )
        .await?;
        let token = login
            .session
            .filter(|token| !token.is_empty() && token.len() <= 4096);
        let Some(token) = token.filter(|_| login.status == "success") else {
            return Err(SolveError::Web("login"));
        };

        let submission = self.upload(file, len, &token, options).await?;
        let job = self.wait_for_job(submission).await?;
        let wcs_bytes = response_bytes(
            self.client.get(self.url(&format!("wcs_file/{job}"))?),
            "WCS download",
        )
        .await?;
        let wcs = Wcs::from_fits(wcs_bytes.as_slice())?;
        let geometry = wcs.geometry(width, height)?;
        Ok(Solution {
            backend: Backend::AstrometryNet,
            wcs: Some(wcs),
            geometry,
        })
    }

    async fn upload(
        &self,
        file: File,
        len: u64,
        token: &str,
        options: &SolveOptions,
    ) -> Result<u64, SolveError> {
        let boundary = format!("ferrosky-{}", Uuid::new_v4().simple());
        let options = submission_parameters(token, options);
        let [begin, end] = multipart_envelope(&boundary, &options);
        let content_length = len + begin.len() as u64 + end.len() as u64;
        let upload = ReaderStream::new(tokio::fs::File::from_std(file).take(len));
        let body = Body::wrap_stream(
            stream::iter([Ok::<_, std::io::Error>(begin)])
                .chain(upload)
                .chain(stream::iter([Ok(end)])),
        );
        let response: Upload = json_response(
            self.client
                .post(self.url("api/upload")?)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header(header::CONTENT_LENGTH, content_length)
                .body(body),
            "upload",
        )
        .await?;
        response
            .id
            .filter(|id| response.status == "success" && *id > 0)
            .ok_or(SolveError::Web("upload"))
    }

    async fn wait_for_job(&self, submission: u64) -> Result<u64, SolveError> {
        let url = self.url(&format!("api/submissions/{submission}"))?;
        let mut failed_jobs = HashSet::new();
        loop {
            let current: Submission =
                json_response(self.client.get(url.clone()), "submission polling").await?;
            if current.jobs.len() > MAX_PENDING_JOBS || current.status.as_deref() == Some("error") {
                return Err(SolveError::Web("submission polling"));
            }
            let mut pending = false;
            for job in current.jobs.into_iter().flatten() {
                if job == 0 || failed_jobs.contains(&job) {
                    continue;
                }
                let state: Job = json_response(
                    self.client.get(self.url(&format!("api/jobs/{job}"))?),
                    "job polling",
                )
                .await?;
                match state.status.as_str() {
                    "success" => return Ok(job),
                    "failure" => {
                        if failed_jobs.len() >= MAX_PENDING_JOBS {
                            return Err(SolveError::Web("job polling"));
                        }
                        failed_jobs.insert(job);
                    }
                    "error" => return Err(SolveError::Web("job polling")),
                    _ => pending = true,
                }
            }
            if !pending
                && current
                    .processing_finished
                    .as_deref()
                    .is_some_and(|value| !value.is_empty())
            {
                return Err(SolveError::NoSolution(
                    "astrometry.net finished without a successful job".to_owned(),
                ));
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
}

impl Solver for WebSolver {
    fn solve<'a>(
        &'a self,
        image: &'a Path,
        options: &'a SolveOptions,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, SolveError>> {
        Box::pin(async move {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => Err(SolveError::Cancelled),
                result = tokio::time::timeout(self.timeout, self.execute(image, options)) => {
                    result.map_err(|_| SolveError::Timeout)?
                }
            }
        })
    }
}

fn open_image(path: &Path) -> Result<(File, u64, [u32; 2]), SolveError> {
    if !path
        .metadata()
        .map_err(|error| SolveError::InputHeader(WcsError::Read(error)))?
        .is_file()
    {
        return Err(SolveError::InvalidRequest(
            "astrometry.net input must be a regular FITS file",
        ));
    }
    let mut file =
        File::open(path).map_err(|error| SolveError::InputHeader(WcsError::Read(error)))?;
    let metadata = file
        .metadata()
        .map_err(|error| SolveError::InputHeader(WcsError::Read(error)))?;
    let len = metadata.len();
    if !metadata.is_file() || len == 0 || len > MAX_UPLOAD_BYTES {
        return Err(SolveError::InvalidRequest(
            "astrometry.net input must be a nonempty regular FITS file up to 512 MiB",
        ));
    }
    let dimensions = wcs::dimensions(BufReader::new(&file)).map_err(SolveError::InputHeader)?;
    file.seek(SeekFrom::Start(0))
        .map_err(|error| io_error("rewind web upload", error))?;
    Ok((file, len, dimensions))
}

fn submission_parameters(token: &str, options: &SolveOptions) -> Value {
    let mut params = json!({
        "session": token,
        "publicly_visible": "n",
        "allow_commercial_use": "n",
        "allow_modifications": "n",
        "crpix_center": true,
    });
    if let Some(hint) = options.hint {
        params["center_ra"] = json!(hint.center.ra.wrap_0_360().deg());
        params["center_dec"] = json!(hint.center.dec.deg());
        params["radius"] = json!(hint.radius.deg());
    }
    if let Some(scale) = options.scale {
        params["scale_units"] = json!("arcsecperpix");
        params["scale_type"] = json!("ul");
        params["scale_lower"] = json!(scale.minimum_arcsec);
        params["scale_upper"] = json!(scale.maximum_arcsec);
    }
    if let Some(downsample) = options.downsample.filter(|value| value.get() > 1) {
        params["downsample_factor"] = json!(downsample.get());
    }
    params
}

fn multipart_envelope(boundary: &str, params: &Value) -> [Bytes; 2] {
    let begin = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"request-json\"\r\nContent-Type: text/plain\r\n\r\n{params}\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"image.fits\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    );
    let end = format!("\r\n--{boundary}--\r\n");
    [Bytes::from(begin), Bytes::from(end)]
}

async fn json_response<T: DeserializeOwned>(
    request: RequestBuilder,
    phase: &'static str,
) -> Result<T, SolveError> {
    let bytes = response_bytes(request, phase).await?;
    serde_json::from_slice(&bytes).map_err(|_| SolveError::Web(phase))
}

async fn response_bytes(
    request: RequestBuilder,
    phase: &'static str,
) -> Result<Vec<u8>, SolveError> {
    let mut response = request.send().await.map_err(|_| SolveError::Web(phase))?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(SolveError::Web(phase));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| SolveError::Web(phase))? {
        if chunk.len() > MAX_RESPONSE_BYTES - bytes.len() {
            return Err(SolveError::Web(phase));
        }
        bytes.extend(&chunk);
    }
    Ok(bytes)
}

#[derive(Deserialize)]
struct Login {
    status: String,
    session: Option<String>,
}

#[derive(Deserialize)]
struct Upload {
    status: String,
    #[serde(rename = "subid")]
    id: Option<u64>,
}

#[derive(Deserialize)]
struct Submission {
    status: Option<String>,
    #[serde(default)]
    jobs: Vec<Option<u64>>,
    processing_finished: Option<String>,
}

#[derive(Deserialize)]
struct Job {
    status: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_https_and_explicit_upload_authorization() {
        let timeout = Duration::from_secs(1);
        assert!(WebSolver::new("https://nova.invalid", "key".into(), false, timeout).is_err());
        assert!(WebSolver::new("http://nova.invalid", "key".into(), true, timeout).is_err());
        assert!(WebSolver::new("https://key@nova.invalid", "key".into(), true, timeout).is_err());
        let solver = WebSolver::new(
            "https://nova.invalid/astrometry",
            "key".into(),
            true,
            timeout,
        )
        .unwrap();
        assert_eq!(
            solver.url("api/login").unwrap().path(),
            "/astrometry/api/login"
        );
    }

    #[test]
    fn multipart_is_private_and_uses_a_generic_filename() {
        let payload = submission_parameters("session", &SolveOptions::default());
        assert_eq!(payload["publicly_visible"], "n");
        assert_eq!(payload["allow_commercial_use"], "n");
        assert_eq!(payload["allow_modifications"], "n");
        let [start, end] = multipart_envelope("test-boundary", &payload);
        let start = std::str::from_utf8(&start).unwrap();
        assert!(start.contains("name=\"request-json\"\r\nContent-Type: text/plain\r\n\r\n"));
        assert!(start.contains("filename=\"image.fits\""));
        assert_eq!(end, "\r\n--test-boundary--\r\n");
    }

    #[tokio::test]
    async fn pre_cancelled_solve_never_opens_or_uploads_an_image() {
        let solver =
            WebSolver::new("https://nova.invalid", "key".into(), true, POLL_INTERVAL).unwrap();
        let token = CancellationToken::new();
        token.cancel();
        assert!(matches!(
            solver
                .solve(Path::new("absent.fits"), &SolveOptions::default(), &token)
                .await,
            Err(SolveError::Cancelled)
        ));
    }
}
