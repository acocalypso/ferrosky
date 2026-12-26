// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Per-instance, atomic autofocus report storage.

use ferrosky_autofocus::run::RunReport;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Write as _},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_BYTES: u64 = 128 * 1024;
const EXTENSION: &str = "json";

/// Failure to read or persist an autofocus report.
#[derive(Debug, thiserror::Error)]
pub enum AutofocusReportError {
    /// There is no report with that run ID.
    #[error("autofocus report {0} does not exist")]
    NotFound(Uuid),
    /// A report exceeds storage limits or does not match its filename.
    #[error("invalid stored autofocus report {0}")]
    Invalid(Uuid),
    /// The report could not be read or written.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The stored JSON is invalid.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// The blocking worker stopped unexpectedly.
    #[error(transparent)]
    Worker(#[from] tokio::task::JoinError),
}

fn path(root: &Path, id: Uuid) -> PathBuf {
    root.join(format!("{id}.{EXTENSION}"))
}

pub(super) fn read(root: &Path, id: Uuid) -> Result<RunReport, AutofocusReportError> {
    let file = match File::open(path(root, id)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(AutofocusReportError::NotFound(id));
        }
        result => result?,
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(AutofocusReportError::Invalid(id));
    }
    let report: RunReport = serde_json::from_slice(&bytes)?;
    if report.id != id {
        return Err(AutofocusReportError::Invalid(id));
    }
    Ok(report)
}

pub(super) fn list(
    root: &Path,
    before: Option<Uuid>,
    limit: usize,
) -> Result<Vec<RunReport>, AutofocusReportError> {
    let entries = match fs::read_dir(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let mut ids = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == EXTENSION)
            && let Some(id) = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| Uuid::parse_str(name).ok())
            && before.is_none_or(|cursor| id < cursor)
        {
            ids.push(id);
        }
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.into_iter()
        .take(limit)
        .map(|id| read(root, id))
        .collect()
}

pub(super) fn write(root: &Path, report: &RunReport) -> Result<(), AutofocusReportError> {
    let bytes = serde_json::to_vec(report)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(AutofocusReportError::Invalid(report.id));
    }
    fs::create_dir_all(root)?;
    let target = path(root, report.id);
    let part = target.with_extension("part");
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut output = opts.open(&part)?;
    let result = (|| {
        output.write_all(&bytes)?;
        output.sync_all()?;
        drop(output);
        fs::rename(&part, target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(part);
    }
    Ok(result?)
}
