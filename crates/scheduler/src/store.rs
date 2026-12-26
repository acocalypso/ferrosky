// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Persistent project store: `<root>/projects/<id>.json` per project and an append-only
//! `<root>/ledger/<id>.jsonl` per project. Writes are serialised by one gate and run on the
//! blocking pool; reads come from an in-memory cache.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ferrosky_core::fsx::atomic_write;
use jiff::Timestamp;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::ledger::{Ledger, LedgerLine};
use crate::model::Project;
use crate::validate::{MAX_PROJECTS, Violation};

pub mod plans;
#[cfg(test)]
mod tests;

/// A project as stored, with its revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StoredProject {
    /// The project.
    pub project: Project,
    /// Content revision (SHA-256 of the project without its rank), for `If-Match`.
    pub revision: String,
    /// Last change.
    pub updated_at: Timestamp,
}

/// Store failure.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// No such project.
    #[error("project not found")]
    NotFound,
    /// The revision no longer matches.
    #[error("project changed since the given revision")]
    Changed,
    /// The project failed validation.
    #[error("project is invalid ({} violation(s))", .0.len())]
    Invalid(Vec<Violation>),
    /// The store holds the maximum number of projects.
    #[error("project limit reached")]
    Limit,
    /// No such saved plan.
    #[error("saved plan not found")]
    PlanNotFound,
    /// There is no project to save.
    #[error("there is no project to save")]
    PlanEmpty,
    /// The store holds the maximum number of saved plans.
    #[error("saved plan limit reached")]
    PlanLimit,
    /// Filesystem failure.
    #[error("store I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// A stored document could not be decoded or encoded.
    #[error("store document unreadable: {0}")]
    Decode(String),
}

impl From<serde_json::Error> for StoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Decode(error.to_string())
    }
}

/// A file the store could not read at open; the other projects stay available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    /// The file.
    pub path: PathBuf,
    /// Why it was skipped.
    pub message: String,
}

#[derive(Default)]
struct Inner {
    projects: BTreeMap<Uuid, StoredProject>,
    ledgers: HashMap<Uuid, Arc<Ledger>>,
}

/// The project store.
pub struct ProjectStore {
    root: PathBuf,
    inner: RwLock<Inner>,
    gate: tokio::sync::Mutex<()>,
    unreadable: Vec<Unreadable>,
}

fn revision_of(project: &Project) -> Result<String, StoreError> {
    let mut neutral = project.clone();
    neutral.rank = 0;
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&neutral)?)))
}

fn check_revision(if_match: Option<&str>, current: &str) -> Result<(), StoreError> {
    match if_match {
        Some(expected) if expected != "*" && expected != current => Err(StoreError::Changed),
        _ => Ok(()),
    }
}

fn project_path(root: &Path, id: Uuid) -> PathBuf {
    root.join("projects").join(format!("{id}.json"))
}

fn ledger_path(root: &Path, id: Uuid) -> PathBuf {
    root.join("ledger").join(format!("{id}.jsonl"))
}

fn write_project(root: &Path, stored: &StoredProject) -> Result<(), StoreError> {
    let bytes = serde_json::to_vec_pretty(stored)?;
    atomic_write(&project_path(root, stored.project.id), &bytes)?;
    Ok(())
}

fn encode_lines(lines: &[LedgerLine]) -> Result<Vec<u8>, StoreError> {
    let mut bytes = Vec::new();
    for line in lines {
        serde_json::to_writer(&mut bytes, line)?;
        bytes.push(b'\n');
    }
    Ok(bytes)
}

/// Replay a ledger file; a torn last line is dropped and truncated away.
fn load_ledger(path: &Path) -> Result<Ledger, StoreError> {
    let mut ledger = Ledger::new();
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(ledger),
        Err(error) => return Err(error.into()),
    };
    let complete = bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |at| at + 1);
    for raw in bytes[..complete].split(|b| *b == b'\n') {
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice::<LedgerLine>(raw) {
            Ok(line) => {
                ledger.apply(line);
            }
            Err(_) => ledger.skip_line(),
        }
    }
    let tail = &bytes[complete..];
    if !tail.is_empty() {
        let file = fs::OpenOptions::new()
            .write(true)
            .append(false)
            .open(path)?;
        if let Ok(line) = serde_json::from_slice::<LedgerLine>(tail) {
            ledger.apply(line);
            file.set_len(bytes.len() as u64)?;
            let mut append = fs::OpenOptions::new().append(true).open(path)?;
            append.write_all(b"\n")?;
            append.sync_data()?;
        } else {
            file.set_len(complete as u64)?;
            file.sync_data()?;
        }
    }
    Ok(ledger)
}

fn needs_compaction(ledger: &Ledger) -> bool {
    let dead = ledger.line_count().saturating_sub(ledger.live_line_count());
    dead * 2 > ledger.line_count()
}

fn compact(path: &Path, ledger: &mut Ledger) -> Result<(), StoreError> {
    atomic_write(path, &encode_lines(&ledger.compacted_lines())?)?;
    ledger.mark_compacted();
    Ok(())
}

struct Loaded {
    projects: BTreeMap<Uuid, StoredProject>,
    ledgers: HashMap<Uuid, Arc<Ledger>>,
    unreadable: Vec<Unreadable>,
}

fn load(root: &Path) -> Result<Loaded, StoreError> {
    fs::create_dir_all(root.join("projects"))?;
    fs::create_dir_all(root.join("ledger"))?;
    let mut unreadable = Vec::new();
    let mut found: Vec<StoredProject> = Vec::new();
    for entry in fs::read_dir(root.join("projects"))? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let decoded = fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|b| serde_json::from_slice::<StoredProject>(&b).map_err(|e| e.to_string()));
        match decoded {
            Ok(stored) if stored.project.id.to_string() == stem => found.push(stored),
            Ok(_) => unreadable.push(Unreadable {
                path,
                message: "file name does not match the project id".into(),
            }),
            Err(message) => unreadable.push(Unreadable { path, message }),
        }
    }
    found.sort_by(|a, b| {
        (a.project.rank, &a.project.name, a.project.id).cmp(&(
            b.project.rank,
            &b.project.name,
            b.project.id,
        ))
    });
    let mut projects = BTreeMap::new();
    let mut ledgers = HashMap::new();
    for (rank, mut stored) in found.into_iter().enumerate() {
        stored.project.rank = u32::try_from(rank).unwrap_or(u32::MAX);
        let id = stored.project.id;
        let path = ledger_path(root, id);
        match load_ledger(&path) {
            Ok(mut ledger) => {
                if needs_compaction(&ledger) {
                    compact(&path, &mut ledger)?;
                }
                ledgers.insert(id, Arc::new(ledger));
            }
            Err(error) => {
                unreadable.push(Unreadable {
                    path,
                    message: error.to_string(),
                });
                ledgers.insert(id, Arc::new(Ledger::new()));
            }
        }
        projects.insert(id, stored);
    }
    Ok(Loaded {
        projects,
        ledgers,
        unreadable,
    })
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| StoreError::Io(std::io::Error::other(e)))?
}

impl ProjectStore {
    /// Open (and create) the store: load projects, replay ledgers, compact bloated ledgers.
    /// Unreadable files are reported by [`ProjectStore::unreadable`] and do not hide the rest.
    pub async fn open(root: PathBuf) -> Result<Self, StoreError> {
        let path = root.clone();
        let loaded = blocking(move || load(&path)).await?;
        Ok(Self {
            root,
            inner: RwLock::new(Inner {
                projects: loaded.projects,
                ledgers: loaded.ledgers,
            }),
            gate: tokio::sync::Mutex::new(()),
            unreadable: loaded.unreadable,
        })
    }

    /// Files that could not be read at open.
    #[must_use]
    pub fn unreadable(&self) -> &[Unreadable] {
        &self.unreadable
    }

    /// All projects by rank.
    #[must_use]
    pub fn list(&self) -> Vec<StoredProject> {
        let mut all: Vec<_> = self.inner.read().projects.values().cloned().collect();
        all.sort_by_key(|s| (s.project.rank, s.project.id));
        all
    }

    /// One project.
    #[must_use]
    pub fn get(&self, id: Uuid) -> Option<StoredProject> {
        self.inner.read().projects.get(&id).cloned()
    }

    /// Add a project at the end of the priority order.
    pub async fn create(&self, mut project: Project) -> Result<StoredProject, StoreError> {
        let _gate = self.gate.lock().await;
        let violations = project.validate();
        if !violations.is_empty() {
            return Err(StoreError::Invalid(violations));
        }
        let count = {
            let inner = self.inner.read();
            if inner.projects.contains_key(&project.id) {
                return Err(StoreError::Invalid(vec![Violation {
                    pointer: "/id".into(),
                    message: "a project with this id exists".into(),
                }]));
            }
            inner.projects.len()
        };
        if count >= MAX_PROJECTS {
            return Err(StoreError::Limit);
        }
        project.rank = u32::try_from(count).unwrap_or(u32::MAX);
        let stored = StoredProject {
            revision: revision_of(&project)?,
            project,
            updated_at: Timestamp::now(),
        };
        let (root, copy) = (self.root.clone(), stored.clone());
        blocking(move || write_project(&root, &copy)).await?;
        let mut inner = self.inner.write();
        inner
            .ledgers
            .insert(stored.project.id, Arc::new(Ledger::new()));
        inner.projects.insert(stored.project.id, stored.clone());
        Ok(stored)
    }

    /// Replace a project; its rank stays. `if_match` is the expected revision (`*` matches any).
    pub async fn replace(
        &self,
        id: Uuid,
        if_match: Option<&str>,
        mut project: Project,
    ) -> Result<StoredProject, StoreError> {
        let _gate = self.gate.lock().await;
        let current = self.get(id).ok_or(StoreError::NotFound)?;
        check_revision(if_match, &current.revision)?;
        let mut violations = project.validate();
        if project.id != id {
            violations.push(Violation {
                pointer: "/id".into(),
                message: "must equal the project id of the path".into(),
            });
        }
        if !violations.is_empty() {
            return Err(StoreError::Invalid(violations));
        }
        project.rank = current.project.rank;
        let stored = StoredProject {
            revision: revision_of(&project)?,
            project,
            updated_at: Timestamp::now(),
        };
        let (root, copy) = (self.root.clone(), stored.clone());
        blocking(move || write_project(&root, &copy)).await?;
        self.inner.write().projects.insert(id, stored.clone());
        Ok(stored)
    }

    /// Delete a project and its ledger; the remaining ranks stay dense.
    pub async fn delete(&self, id: Uuid, if_match: Option<&str>) -> Result<(), StoreError> {
        let _gate = self.gate.lock().await;
        let current = self.get(id).ok_or(StoreError::NotFound)?;
        check_revision(if_match, &current.revision)?;
        let root = self.root.clone();
        blocking(move || {
            for path in [project_path(&root, id), ledger_path(&root, id)] {
                match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(())
        })
        .await?;
        {
            let mut inner = self.inner.write();
            inner.projects.remove(&id);
            inner.ledgers.remove(&id);
        }
        let order: Vec<Uuid> = self.list().iter().map(|s| s.project.id).collect();
        self.apply_order(&order).await
    }

    /// Set the priority order; `order` must be a permutation of all project ids.
    pub async fn set_order(&self, order: &[Uuid]) -> Result<(), StoreError> {
        let _gate = self.gate.lock().await;
        let mut expected: Vec<Uuid> = self.inner.read().projects.keys().copied().collect();
        let mut given = order.to_vec();
        expected.sort_unstable();
        given.sort_unstable();
        if expected != given {
            return Err(StoreError::Invalid(vec![Violation {
                pointer: "/order".into(),
                message: "must list every project id exactly once".into(),
            }]));
        }
        self.apply_order(order).await
    }

    /// Persist and cache dense ranks for `order`; rewrites only changed files.
    async fn apply_order(&self, order: &[Uuid]) -> Result<(), StoreError> {
        let changed: Vec<StoredProject> = {
            let inner = self.inner.read();
            order
                .iter()
                .enumerate()
                .filter_map(|(rank, id)| {
                    let rank = u32::try_from(rank).unwrap_or(u32::MAX);
                    inner
                        .projects
                        .get(id)
                        .filter(|s| s.project.rank != rank)
                        .map(|s| {
                            let mut next = s.clone();
                            next.project.rank = rank;
                            next
                        })
                })
                .collect()
        };
        if changed.is_empty() {
            return Ok(());
        }
        let (root, copy) = (self.root.clone(), changed.clone());
        blocking(move || copy.iter().try_for_each(|s| write_project(&root, s))).await?;
        let mut inner = self.inner.write();
        for stored in changed {
            inner.projects.insert(stored.project.id, stored);
        }
        Ok(())
    }

    /// Append one line to a project's ledger; the file is synced before this returns. A line
    /// that would not change the state (known image id, unknown image for a grade) is ignored.
    pub async fn append(&self, project: Uuid, line: LedgerLine) -> Result<(), StoreError> {
        let _gate = self.gate.lock().await;
        let ledger = self.ledger(project).ok_or(StoreError::NotFound)?;
        if !ledger.accepts(&line) {
            return Ok(());
        }
        let path = ledger_path(&self.root, project);
        let bytes = encode_lines(std::slice::from_ref(&line))?;
        let written = path.clone();
        blocking(move || {
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(written)?;
            file.write_all(&bytes)?;
            file.sync_data()?;
            Ok(())
        })
        .await?;
        drop(ledger);
        let snapshot = {
            let mut inner = self.inner.write();
            let slot = inner
                .ledgers
                .get_mut(&project)
                .ok_or(StoreError::NotFound)?;
            let live = Arc::make_mut(slot);
            live.apply(line);
            needs_compaction(live).then(|| live.clone())
        };
        if let Some(mut compacted) = snapshot {
            let target = path;
            blocking(move || compact(&target, &mut compacted)).await?;
            if let Some(slot) = self.inner.write().ledgers.get_mut(&project) {
                Arc::make_mut(slot).mark_compacted();
            }
        }
        Ok(())
    }

    /// A snapshot of a project's ledger.
    #[must_use]
    pub fn ledger(&self, project: Uuid) -> Option<Arc<Ledger>> {
        self.inner.read().ledgers.get(&project).cloned()
    }
}
