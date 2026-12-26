// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Explicit offline DSS2 downloads and the fixed list of survey hosts.
#[path = "surveys/proxy.rs"]
pub(super) mod proxy;
use super::{CoreHandle, JobResult, Preemption, failed};
use crate::jobs::{JobCtx, JobError, JobSnapshot, ResourceId};
use ferrosky_core::error::ErrorKind;
use ferrosky_hips::{Config, Tile};
use ferrosky_proto::{MAX_DSS_ORDER, SurveyLevel, SurveyStatus};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

pub use proxy::{SurveyImage, survey_properties};

const ROOT: &str = "https://stpubdata.s3.us-east-1.amazonaws.com/mast/skybackgrounds/DSSColor";
const PREVIEW: &str = "Norder3/Allsky.jpg";
const RESOURCE: ResourceId = ResourceId("survey.dss2");
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const RESERVE: u64 = 128 * 1024 * 1024;

fn files(order: u8) -> impl Iterator<Item = String> {
    let survey = Config::new("dss2-color", ROOT, 9)
        .validate()
        .expect("fixed DSS2 definition");
    (0..12u64 << (2 * order)).map(move |index| {
        survey
            .path(Tile::new(order, index).expect("bounded tile"))
            .expect("known order")
    })
}

fn inventory(root: &Path) -> io::Result<(SurveyStatus, Vec<String>)> {
    let free = crate::guider::free_bytes(root);
    let mut status = SurveyStatus {
        bytes: 0,
        levels: Vec::new(),
        free: (free != u64::MAX).then_some(free),
        active: None,
    };
    let mut missing = Vec::new();
    let mut total = 0;
    let mut present = 0;
    let mut needed = 0;
    let mut stored = std::collections::HashMap::new();
    for order in 0..=MAX_DSS_ORDER {
        let dir = root.join(format!("Norder{order}"));
        if !dir.try_exists()? {
            continue;
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && entry.file_name().to_string_lossy().starts_with("Dir")
            {
                for tile in fs::read_dir(entry.path())? {
                    let tile = tile?;
                    if tile.file_type()?.is_file() {
                        stored.insert(tile.path(), tile.metadata()?.len());
                    }
                }
            }
        }
    }
    let preview = root.join(PREVIEW);
    if preview.try_exists()? {
        stored.insert(preview.clone(), fs::metadata(preview)?.len());
    }
    for order in 0..=MAX_DSS_ORDER {
        for path in (order == 0)
            .then(|| PREVIEW.to_owned())
            .into_iter()
            .chain(files(order))
        {
            total += 1;
            if let Some(size) = stored
                .get(&root.join(&path))
                .filter(|n| (4..=MAX_BYTES).contains(*n))
            {
                present += 1;
                status.bytes += size;
            } else {
                needed += if path == PREVIEW {
                    1024 * 1024
                } else {
                    64 * 1024
                };
                missing.push(path);
            }
        }
        status.levels.push(SurveyLevel {
            order,
            total,
            present,
            needed,
        });
    }
    Ok((status, missing))
}

/// Load one picture; `None` when the survey has none at this place (HTTP 404).
async fn fetch(client: &reqwest::Client, url: &str) -> Result<Option<Vec<u8>>, String> {
    let mut response = client.get(url).send().await.map_err(|e| e.to_string())?;
    match response.status() {
        reqwest::StatusCode::OK => {}
        reqwest::StatusCode::NOT_FOUND => return Ok(None),
        status => return Err(format!("survey HTTP {status}")),
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if (data.len() + chunk.len()) as u64 > MAX_BYTES {
            return Err("oversized survey image".into());
        }
        data.extend_from_slice(&chunk);
    }
    Ok(Some(data))
}

fn publish(path: &Path, data: &[u8]) -> io::Result<()> {
    let part = path.with_extension("jpg.part");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let result = fs::write(&part, data).and_then(|()| fs::rename(&part, path));
    if result.is_err() {
        let _ = fs::remove_file(part);
    }
    result
}

fn io_failure(
    error: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> crate::jobs::JobOutcome {
    failed(ErrorKind::Io, error.into().to_string())
}

impl CoreHandle {
    /// Read installed levels without contacting the provider.
    ///
    /// # Errors
    /// The survey directory is unreadable.
    pub async fn survey_status(&self) -> io::Result<SurveyStatus> {
        let root = self.0.survey_root.clone();
        let mut status = tokio::task::spawn_blocking(move || inventory(&root).map(|pair| pair.0))
            .await
            .map_err(io::Error::other)??;
        status.active = self.jobs().holder(&RESOURCE);
        Ok(status)
    }

    /// Download missing files, or delete managed images when order is absent.
    ///
    /// # Errors
    /// Another job owns the resource or this daemon cannot accept commands.
    pub fn survey_job(&self, order: Option<u8>) -> Result<JobSnapshot, JobError> {
        let kind = if order.is_some() {
            "surveys.download"
        } else {
            "surveys.delete"
        };
        self.run_job(
            kind,
            vec![RESOURCE],
            Preemption::Never,
            move |core, ctx| async move { transfer(core.0.survey_root.clone(), order, ctx, ROOT).await },
        )
    }
}

async fn transfer(root: PathBuf, order: Option<u8>, ctx: JobCtx, base: &str) -> JobResult {
    let dir = root.clone();
    let _guard = tokio::task::spawn_blocking(move || -> io::Result<_> {
        fs::create_dir_all(&dir)?;
        let file = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("survey.lock"))?;
        file.try_lock().map_err(io::Error::other)?;
        Ok(file)
    })
    .await
    .map_err(io_failure)?
    .map_err(io_failure)?;
    let Some(order) = order else {
        return tokio::task::spawn_blocking(move || {
            for path in (0..=MAX_DSS_ORDER)
                .flat_map(files)
                .chain([PREVIEW.to_owned()])
            {
                if ctx.token.is_cancelled() {
                    return Err(crate::jobs::JobOutcome::Cancelled);
                }
                let target = root.join(path);
                for name in [target.with_extension("jpg.part"), target] {
                    if let Err(e) = fs::remove_file(name)
                        && e.kind() != io::ErrorKind::NotFound
                    {
                        return Err(io_failure(e));
                    }
                }
            }
            Ok(serde_json::Value::Null)
        })
        .await
        .map_err(io_failure)?;
    };
    let dir = root.clone();
    let (status, missing) = tokio::task::spawn_blocking(move || inventory(&dir))
        .await
        .map_err(io_failure)?
        .map_err(io_failure)?;
    let level = status
        .levels
        .get(usize::from(order))
        .ok_or_else(|| failed(ErrorKind::InvalidArgument, "Unsupported DSS2 order"))?;
    if status
        .free
        .is_some_and(|free| level.needed > 0 && free < level.needed + RESERVE)
    {
        return Err(io_failure("Insufficient free disk space for DSS2"));
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(io_failure)?;
    let mut done = level.present;
    let mut free = status.free.unwrap_or(u64::MAX);
    for path in missing
        .into_iter()
        .take((level.total - level.present) as usize)
    {
        ctx.progress(
            Some(f64::from(done) / f64::from(level.total)),
            Some(&format!("DSS2 {done} / {}", level.total)),
        );
        let url = format!("{base}/{path}");
        let bytes = tokio::select! {
            ()=ctx.token.cancelled()=>return Err(crate::jobs::JobOutcome::Cancelled),
            result=fetch(&client,&url)=>result.map_err(io_failure)?,
        }
        .filter(|data| proxy::valid(data))
        .ok_or_else(|| io_failure("Incomplete DSS2 JPEG"))?;
        free = free.saturating_sub(bytes.len() as u64);
        if free < RESERVE {
            return Err(io_failure("DSS2 disk reserve reached"));
        }
        let target = root.join(path);
        tokio::task::spawn_blocking(move || publish(&target, &bytes))
            .await
            .map_err(io_failure)?
            .map_err(io_failure)?;
        done += 1;
    }
    ctx.progress(Some(1.), Some("DSS2"));
    Ok(serde_json::json!({"order":order,"files":done}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobManager, JobOutcome, JobSpec};
    use ferrosky_core::{bus::Emitter, clock::ManualClock};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn survey_download_cancels_resumes_and_deletes_only_managed_files() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mirror = format!("http://{}", listener.local_addr().unwrap());
        let manager = JobManager::new(
            Emitter::from_fn(|_| {}),
            Arc::new(ManualClock::default()),
            Duration::from_secs(60),
            20,
        );
        let start = |order| {
            let path = root.to_path_buf();
            let url = mirror.clone();
            manager
                .spawn(
                    JobSpec {
                        kind: "surveys.test",
                        resources: vec![RESOURCE],
                        preempt: false,
                    },
                    move |ctx| async move {
                        transfer(path, order, ctx, &url)
                            .await
                            .map_or_else(|e| e, JobOutcome::Succeeded)
                    },
                )
                .unwrap()
                .id
        };
        let timeout = Duration::from_secs(15);
        let (signal, ready) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut signal = Some(signal);
            for i in 0usize..14 {
                let (mut socket, _) = tokio::time::timeout(timeout, listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
                let mut buf = [0; 2048];
                let n = socket.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]);
                if i == 0 {
                    assert!(request.contains(PREVIEW));
                } else {
                    assert!(request.contains(&format!("Npix{}.jpg", i.saturating_sub(2))));
                }
                if i == 1 {
                    signal.take().unwrap().send(()).unwrap();
                    let _ = socket.read(&mut buf).await;
                    continue;
                }
                socket.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 6\r\n\r\n\xff\xd8\xff\x01\xff\xd9").await.unwrap();
            }
        });
        let first = start(Some(0));
        tokio::time::timeout(timeout, ready).await.unwrap().unwrap();
        assert!(manager.cancel(first).is_some());
        assert!(matches!(
            manager.wait(first, timeout).await.unwrap().outcome,
            Some(JobOutcome::Cancelled)
        ));
        assert_eq!(inventory(root).unwrap().0.levels[0].present, 1);
        let second = start(Some(0));
        assert!(matches!(
            manager.wait(second, timeout).await.unwrap().outcome,
            Some(JobOutcome::Succeeded(_))
        ));
        server.await.unwrap();
        let status = inventory(root).unwrap().0;
        assert_eq!(status.levels[0].needed, 0);
        assert_eq!(status.levels[1].present, 13);
        assert_eq!(status.levels[1].total, 61);
        fs::write(root.join("other.jpg"), [0]).unwrap();
        let remove = start(None);
        assert!(matches!(
            manager.wait(remove, timeout).await.unwrap().outcome,
            Some(JobOutcome::Succeeded(_))
        ));
        assert_eq!(inventory(root).unwrap().0.bytes, 0);
        assert!(root.join("other.jpg").exists());
    }
}
