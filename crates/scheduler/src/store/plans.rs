// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Saved night plans: `<root>/plans/<id>.json`, each a named copy of the projects. They are read
//! from disk when asked for, since nobody needs them while a night runs.

use std::fs;
use std::path::{Path, PathBuf};

use ferrosky_core::fsx::atomic_write;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{ProjectStore, StoreError, blocking};
use crate::model::Project;
use crate::validate::Violation;
use crate::wire::PlanSummary;

/// Largest number of saved plans.
pub const MAX_PLANS: usize = 200;
/// Longest name of a plan in characters.
const MAX_NAME: usize = 200;

/// A saved night plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPlan {
    /// Stable identifier.
    pub id: Uuid,
    /// Display name, unique among the plans.
    pub name: String,
    /// When it was saved.
    pub saved_at: Timestamp,
    /// The projects by rank.
    pub projects: Vec<Project>,
}

impl StoredPlan {
    /// What a list shows of the plan.
    #[must_use]
    pub fn summary(&self) -> PlanSummary {
        PlanSummary {
            id: self.id,
            name: self.name.clone(),
            saved_at: self.saved_at,
            projects: u32::try_from(self.projects.len()).unwrap_or(u32::MAX),
            targets: self
                .projects
                .iter()
                .filter(|project| project.enabled)
                .flat_map(|project| &project.targets)
                .filter(|target| target.enabled)
                .map(|target| target.name.clone())
                .collect(),
        }
    }
}

fn plan_path(root: &Path, id: Uuid) -> PathBuf {
    root.join("plans").join(format!("{id}.json"))
}

/// Every readable plan by name. A damaged file is left alone and does not hide the others.
fn read_all(root: &Path) -> Result<Vec<StoredPlan>, StoreError> {
    let entries = match fs::read_dir(root.join("plans")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut plans = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let name = path.file_name().and_then(|name| name.to_str());
        if let Ok(bytes) = fs::read(&path)
            && let Ok(plan) = serde_json::from_slice::<StoredPlan>(&bytes)
            && name == Some(&format!("{}.json", plan.id))
        {
            plans.push(plan);
        }
    }
    plans.sort_by_cached_key(|plan| (plan.name.to_lowercase(), plan.id));
    Ok(plans)
}

impl ProjectStore {
    /// The saved plans by name.
    pub async fn plans(&self) -> Result<Vec<StoredPlan>, StoreError> {
        let root = self.root.clone();
        blocking(move || read_all(&root)).await
    }

    /// One saved plan.
    pub async fn plan(&self, id: Uuid) -> Result<StoredPlan, StoreError> {
        let path = plan_path(&self.root, id);
        blocking(move || match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(StoreError::PlanNotFound)
            }
            Err(error) => Err(error.into()),
        })
        .await
    }

    /// Save `projects` as a plan. A plan with the same name (letter case aside) is replaced.
    pub async fn save_plan(
        &self,
        name: &str,
        projects: Vec<Project>,
    ) -> Result<StoredPlan, StoreError> {
        let _gate = self.gate.lock().await;
        let name = name.trim().to_owned();
        if name.is_empty() || name.chars().count() > MAX_NAME {
            return Err(StoreError::Invalid(vec![Violation {
                pointer: "/name".into(),
                message: format!("must be 1 to {MAX_NAME} characters"),
            }]));
        }
        if projects.is_empty() {
            return Err(StoreError::PlanEmpty);
        }
        let root = self.root.clone();
        blocking(move || {
            let plans = read_all(&root)?;
            let same = plans
                .iter()
                .find(|plan| plan.name.to_lowercase() == name.to_lowercase());
            if same.is_none() && plans.len() >= MAX_PLANS {
                return Err(StoreError::PlanLimit);
            }
            let plan = StoredPlan {
                id: same.map_or_else(Uuid::new_v4, |plan| plan.id),
                name,
                saved_at: Timestamp::now(),
                projects,
            };
            fs::create_dir_all(root.join("plans"))?;
            atomic_write(
                &plan_path(&root, plan.id),
                &serde_json::to_vec_pretty(&plan)?,
            )?;
            Ok(plan)
        })
        .await
    }

    /// Delete a saved plan. The projects stay.
    pub async fn delete_plan(&self, id: Uuid) -> Result<(), StoreError> {
        let _gate = self.gate.lock().await;
        let path = plan_path(&self.root, id);
        blocking(move || match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(StoreError::PlanNotFound)
            }
            Err(error) => Err(error.into()),
        })
        .await
    }
}
