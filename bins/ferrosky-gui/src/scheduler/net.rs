// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Night plan operations run on the desktop network runtime.

use ferrosky_client::{Client, ClientError};
use ferrosky_proto::Uuid;
use ferrosky_scheduler::{
    ledger::TargetProgress,
    model::Project,
    preview::Preview,
    store::StoredProject,
    wire::{FramePage, FrameQuery, GradeChoice, PlanSummary, SchedulerStatus},
};
use std::collections::HashMap;

pub(crate) enum Request {
    Search(Uuid, crate::targets::Search),
    Refresh,
    Status,
    Chart(Uuid, Box<Project>),
    Preview,
    Save(Box<Project>, Option<String>),
    /// The project and its revision, so that a change by someone else is noticed.
    Delete(Uuid, String),
    Order(Vec<Uuid>),
    Pin(Uuid),
    Unpin,
    Skip(Uuid),
    Frames(Uuid, Uuid, Option<String>),
    Grade(Uuid, Uuid, Uuid, GradeChoice),
    Plans,
    SavePlan(String),
    LoadPlan(Uuid),
    DeletePlan(Uuid),
    /// Save the example under this name and load it.
    ExamplePlan(String),
}

pub(crate) struct Snapshot {
    pub filters: Vec<String>,
    pub moon: Option<(f64, f64)>,
    pub projects: Vec<StoredProject>,
    pub status: SchedulerStatus,
    pub progress: HashMap<Uuid, Vec<TargetProgress>>,
}

pub(crate) enum Reply {
    Search(Uuid, u64, Result<Vec<crate::network::Target>, String>),
    Snapshot(Box<Snapshot>),
    Status(Box<SchedulerStatus>, Option<(Uuid, Vec<TargetProgress>)>),
    Chart(Option<Box<super::visibility::Chart>>),
    Preview(Box<Preview>, Option<super::timeline::SkyStrip>),
    /// The night could not be simulated; the projects stay usable.
    NoPreview(String),
    Frames(Uuid, Uuid, FramePage),
    Saved,
    Changed,
    Plans(Vec<PlanSummary>),
    PlanLoaded,
}

impl Request {
    pub(crate) async fn execute(self, client: &Client) -> Result<Reply, ClientError> {
        let scheduler = client.scheduler();
        match self {
            Self::Search(target, request) => {
                let results = crate::network::search(client, &request.query, request.filter)
                    .await
                    .map_err(|e| crate::i18n::client_error_text(&e));
                return Ok(Reply::Search(target, request.id, results));
            }
            Self::Chart(id, project) => {
                let profile = client.active_profile().await?;
                let mut settings = client.profile_settings(profile.id).await?;
                let now = client.night(None).await?.at;
                let chart = tokio::task::spawn_blocking(move || {
                    let site = serde_json::from_value(settings["site"].take()).ok()?;
                    let model = ferrosky_app::scheduler::site_model(&site, None);
                    super::visibility::Chart::compute(&model, &project, id, now).map(Box::new)
                })
                .await
                .ok()
                .flatten();
                return Ok(Reply::Chart(chart));
            }
            Self::Status => {
                let status = scheduler.status().await?;
                let progress = if let Some(v) = &status.visit {
                    Some((v.project_id, scheduler.progress(v.project_id).await?))
                } else {
                    None
                };
                return Ok(Reply::Status(Box::new(status), progress));
            }
            Self::Refresh => return refresh(client).await,
            Self::Preview => {
                return Ok(preview(client)
                    .await
                    .unwrap_or_else(|e| Reply::NoPreview(crate::i18n::client_error_text(&e))));
            }
            Self::Delete(id, tag) => {
                scheduler.delete_project(id, Some(&tag)).await?;
                return Ok(Reply::Saved);
            }
            Self::Save(project, etag) => {
                if let Some(tag) = etag {
                    scheduler
                        .replace_project(project.id, Some(&tag), &project)
                        .await?;
                } else {
                    scheduler.create_project(&project).await?;
                }
                return Ok(Reply::Saved);
            }
            Self::Order(order) => {
                scheduler.set_priorities(&order).await?;
            }
            request @ (Self::Plans
            | Self::SavePlan(_)
            | Self::LoadPlan(_)
            | Self::DeletePlan(_)
            | Self::ExamplePlan(_)) => return saved_plans(request, client).await,
            Self::Pin(target) => {
                scheduler.pin(target).await?;
            }
            Self::Unpin => {
                scheduler.clear_pin().await?;
            }
            Self::Skip(target) => {
                scheduler.skip(target).await?;
            }
            Self::Frames(id, goal, cursor) => {
                let page = scheduler
                    .frames(
                        id,
                        &FrameQuery {
                            goal_id: Some(goal),
                            cursor,
                            limit: Some(25),
                            ..FrameQuery::default()
                        },
                    )
                    .await?;
                return Ok(Reply::Frames(id, goal, page));
            }
            Self::Grade(id, goal, image, grade) => {
                scheduler.grade_frame(id, image, grade).await?;
                let page = scheduler
                    .frames(
                        id,
                        &FrameQuery {
                            goal_id: Some(goal),
                            limit: Some(25),
                            ..FrameQuery::default()
                        },
                    )
                    .await?;
                return Ok(Reply::Frames(id, goal, page));
            }
        }
        Ok(Reply::Changed)
    }
}

/// Everything about saved plans; the answer is the new list or that a plan was loaded.
async fn saved_plans(request: Request, client: &Client) -> Result<Reply, ClientError> {
    let scheduler = client.scheduler();
    match request {
        Request::LoadPlan(id) => {
            scheduler.load_plan(id).await?;
            return Ok(Reply::PlanLoaded);
        }
        Request::ExamplePlan(name) => {
            let plan = scheduler.example_plan(&name).await?;
            scheduler.load_plan(plan.id).await?;
            return Ok(Reply::PlanLoaded);
        }
        Request::SavePlan(name) => {
            scheduler.save_plan(&name).await?;
        }
        Request::DeletePlan(id) => scheduler.delete_plan(id).await?,
        _ => {}
    }
    Ok(Reply::Plans(scheduler.plans().await?))
}

async fn refresh(client: &Client) -> Result<Reply, ClientError> {
    let scheduler = client.scheduler();
    let profile = client.active_profile().await?;
    let mut settings = client.profile_settings(profile.id).await?;
    let moon = if let (Ok(site), Ok(forecast)) = (
        serde_json::from_value(settings["site"].take()),
        client.night(None).await,
    ) {
        let site = ferrosky_app::scheduler::site_model(&site, None);
        ferrosky_scheduler::sky::moon::moon_age_days(forecast.at.0, &site)
            .map(|age| (age, forecast.moon.altitude_deg))
    } else {
        None
    };
    let filters = settings["filters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["name"].as_str().map(str::to_owned))
        .collect();
    let projects = scheduler.projects().await?.projects;
    let status = scheduler.status().await?;
    let mut progress = HashMap::new();
    for stored in &projects {
        let id = stored.project.id;
        progress.insert(id, scheduler.progress(id).await?);
    }
    Ok(Reply::Snapshot(Box::new(Snapshot {
        filters,
        moon,
        projects,
        status,
        progress,
    })))
}

async fn preview(client: &Client) -> Result<Reply, ClientError> {
    let scheduler = client.scheduler();
    let profile = client.active_profile().await?;
    let mut settings = client.profile_settings(profile.id).await?;
    let projects = scheduler.projects().await?.projects;
    let preview = scheduler.preview(None, None).await?;
    let plan = preview.clone();
    let sky = tokio::task::spawn_blocking(move || {
        let site = serde_json::from_value(settings["site"].take()).ok()?;
        let site = ferrosky_app::scheduler::site_model(&site, None);
        super::timeline::SkyStrip::compute(&site, &plan, &projects)
    })
    .await
    .ok()
    .flatten();
    Ok(Reply::Preview(Box::new(preview), sky))
}
