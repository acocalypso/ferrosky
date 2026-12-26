// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The night scheduler (`/scheduler/*`, API.md section 13): one typed method per route, and the
//! decoder of the `scheduler.*` events.

use crate::{Client, ClientError};
use ferrosky_proto::EventFrame;
use ferrosky_scheduler::ledger::{FrameEntry, TargetProgress};
use ferrosky_scheduler::model::Project;
use ferrosky_scheduler::planner::Outcome;
use ferrosky_scheduler::preview::Preview;
use ferrosky_scheduler::store::StoredProject;
use ferrosky_scheduler::wire::{
    EvaluateRequest, FramePage, FrameQuery, GradeChoice, GradePatch, PlanRequest, PlanSummary,
    PreviewRequest, PriorityRequest, ProjectList, SchedulerDecisionEvent, SchedulerFrameEvent,
    SchedulerProgressEvent, SchedulerProjectEvent, SchedulerStatus, SchedulerVisitEvent,
    TargetRequest,
};
use jiff::Timestamp;
use reqwest::{Method, header};
use uuid::Uuid;

/// A stored project with the entity tag for a conditional edit.
#[derive(Clone, Debug)]
pub struct TaggedProject {
    /// The project and its revision.
    pub value: StoredProject,
    /// The `ETag` exactly as returned by the daemon.
    pub etag: String,
}

/// A typed `scheduler.*` event.
#[derive(Clone, Debug, PartialEq)]
pub enum SchedulerEvent {
    /// `scheduler.decision`.
    Decision(SchedulerDecisionEvent),
    /// `scheduler.visit`.
    Visit(SchedulerVisitEvent),
    /// `scheduler.progress`.
    Progress(SchedulerProgressEvent),
    /// `scheduler.frame`.
    Frame(SchedulerFrameEvent),
    /// `scheduler.project`.
    Project(SchedulerProjectEvent),
}

impl SchedulerEvent {
    /// Decode a frame of the event stream; `None` for another topic.
    ///
    /// # Errors
    ///
    /// [`ClientError::Decode`] when the payload does not match the topic.
    pub fn from_frame(frame: &EventFrame) -> Option<Result<Self, ClientError>> {
        fn decode<T: serde::de::DeserializeOwned>(
            frame: &EventFrame,
            wrap: fn(T) -> SchedulerEvent,
        ) -> Result<SchedulerEvent, ClientError> {
            serde_json::from_value(frame.data.clone())
                .map(wrap)
                .map_err(|e| ClientError::Decode(e.to_string()))
        }
        Some(match frame.topic.as_str() {
            "scheduler.decision" => decode(frame, Self::Decision),
            "scheduler.visit" => decode(frame, Self::Visit),
            "scheduler.progress" => decode(frame, Self::Progress),
            "scheduler.frame" => decode(frame, Self::Frame),
            "scheduler.project" => decode(frame, Self::Project),
            _ => return None,
        })
    }
}

/// The scheduler routes of one [`Client`].
#[derive(Clone, Copy)]
pub struct SchedulerApi<'a> {
    client: &'a Client,
}

impl Client {
    /// The night scheduler routes.
    #[must_use]
    pub const fn scheduler(&self) -> SchedulerApi<'_> {
        SchedulerApi { client: self }
    }
}

fn frames_path(project: Uuid, query: &FrameQuery) -> String {
    let mut parts = Vec::new();
    if let Some(target) = query.target_id {
        parts.push(format!("targetId={target}"));
    }
    if let Some(goal) = query.goal_id {
        parts.push(format!("goalId={goal}"));
    }
    if let Some(grade) = &query.grade {
        parts.push(format!("grade={grade}"));
    }
    if let Some(limit) = query.limit {
        parts.push(format!("limit={limit}"));
    }
    if let Some(cursor) = &query.cursor {
        parts.push(format!("cursor={cursor}"));
    }
    let base = format!("/scheduler/projects/{project}/frames");
    if parts.is_empty() {
        base
    } else {
        format!("{base}?{}", parts.join("&"))
    }
}

impl SchedulerApi<'_> {
    async fn tagged(&self, request: reqwest::RequestBuilder) -> Result<TaggedProject, ClientError> {
        let response = self.client.send(request).await?;
        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| ClientError::Decode("project response has no usable ETag".into()))?
            .to_owned();
        Ok(TaggedProject {
            value: Client::decode(response).await?,
            etag,
        })
    }

    /// `GET /scheduler`: the visit, the last decision, the pin and tonight's skips.
    pub async fn status(&self) -> Result<SchedulerStatus, ClientError> {
        self.client.get_json("/scheduler").await
    }

    /// `GET /scheduler/projects`: projects by rank and unreadable store files.
    pub async fn projects(&self) -> Result<ProjectList, ClientError> {
        self.client.get_json("/scheduler/projects").await
    }

    /// `POST /scheduler/projects`: add a project at the end of the priority order.
    pub async fn create_project(&self, project: &Project) -> Result<TaggedProject, ClientError> {
        let request = self
            .client
            .req(
                Method::POST,
                "/scheduler/projects",
                Some(self.client.inner.timeout),
            )?
            .json(project);
        self.tagged(request).await
    }

    /// `GET /scheduler/projects/{id}` with its entity tag.
    pub async fn project(&self, id: Uuid) -> Result<TaggedProject, ClientError> {
        let request = self.client.req(
            Method::GET,
            &format!("/scheduler/projects/{id}"),
            Some(self.client.inner.timeout),
        )?;
        self.tagged(request).await
    }

    /// `PUT /scheduler/projects/{id}`; `etag` becomes `If-Match`.
    pub async fn replace_project(
        &self,
        id: Uuid,
        etag: Option<&str>,
        project: &Project,
    ) -> Result<TaggedProject, ClientError> {
        let mut request = self
            .client
            .req(
                Method::PUT,
                &format!("/scheduler/projects/{id}"),
                Some(self.client.inner.timeout),
            )?
            .json(project);
        if let Some(etag) = etag {
            request = request.header(header::IF_MATCH, etag);
        }
        self.tagged(request).await
    }

    /// `DELETE /scheduler/projects/{id}`.
    pub async fn delete_project(&self, id: Uuid, etag: Option<&str>) -> Result<(), ClientError> {
        let mut request = self.client.req(
            Method::DELETE,
            &format!("/scheduler/projects/{id}"),
            Some(self.client.inner.timeout),
        )?;
        if let Some(etag) = etag {
            request = request.header(header::IF_MATCH, etag);
        }
        self.client.send(request).await?;
        Ok(())
    }

    /// `PUT /scheduler/priorities`: every project id once, highest priority first.
    pub async fn set_priorities(&self, order: &[Uuid]) -> Result<ProjectList, ClientError> {
        let body = PriorityRequest {
            order: order.to_vec(),
        };
        self.client
            .send_json(Method::PUT, "/scheduler/priorities", &body)
            .await
    }

    /// `GET /scheduler/projects/{id}/progress`.
    pub async fn progress(&self, id: Uuid) -> Result<Vec<TargetProgress>, ClientError> {
        self.client
            .get_json(&format!("/scheduler/projects/{id}/progress"))
            .await
    }

    /// `GET /scheduler/projects/{id}/frames`.
    pub async fn frames(&self, id: Uuid, query: &FrameQuery) -> Result<FramePage, ClientError> {
        self.client.get_json(&frames_path(id, query)).await
    }

    /// `PATCH /scheduler/projects/{id}/frames/{imageId}`: set a final grade by hand.
    pub async fn grade_frame(
        &self,
        id: Uuid,
        image: Uuid,
        grade: GradeChoice,
    ) -> Result<FrameEntry, ClientError> {
        self.client
            .send_json(
                Method::PATCH,
                &format!("/scheduler/projects/{id}/frames/{image}"),
                &GradePatch { grade },
            )
            .await
    }

    /// `GET /scheduler/decision`: the last decision with its rejections and scores.
    pub async fn decision(&self) -> Result<Outcome, ClientError> {
        self.client.get_json("/scheduler/decision").await
    }

    /// `POST /scheduler/evaluate`: the decision at `at` (now by default), nothing recorded.
    pub async fn evaluate(&self, at: Option<Timestamp>) -> Result<Outcome, ClientError> {
        self.client
            .send_json(Method::POST, "/scheduler/evaluate", &EvaluateRequest { at })
            .await
    }

    /// `POST /scheduler/build`: create a native sequence without loading it.
    pub async fn build(
        &self,
        request: &ferrosky_scheduler::wire::BuildRequest,
    ) -> Result<ferrosky_sequencer::SequenceDoc, ClientError> {
        self.client
            .send_json(Method::POST, "/scheduler/build", request)
            .await
    }

    /// `POST /scheduler/preview`: the simulated night, no side effects.
    pub async fn preview(
        &self,
        at: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> Result<Preview, ClientError> {
        self.client
            .send_json(
                Method::POST,
                "/scheduler/preview",
                &PreviewRequest { at, until },
            )
            .await
    }

    /// `GET /scheduler/plans`: the saved night plans by name.
    pub async fn plans(&self) -> Result<Vec<PlanSummary>, ClientError> {
        self.client.get_json("/scheduler/plans").await
    }

    /// `POST /scheduler/plans`: save the current projects; a plan with this name is replaced.
    pub async fn save_plan(&self, name: &str) -> Result<PlanSummary, ClientError> {
        let body = PlanRequest {
            name: name.to_owned(),
        };
        self.client
            .send_json(Method::POST, "/scheduler/plans", &body)
            .await
    }

    /// `POST /scheduler/plans/example`: save an example with four targets for the coming night.
    pub async fn example_plan(&self, name: &str) -> Result<PlanSummary, ClientError> {
        let body = PlanRequest {
            name: name.to_owned(),
        };
        self.client
            .send_json(Method::POST, "/scheduler/plans/example", &body)
            .await
    }

    /// `POST /scheduler/plans/{id}/load`: bring the projects of a plan back; others are
    /// switched off.
    pub async fn load_plan(&self, id: Uuid) -> Result<ProjectList, ClientError> {
        let request = self.client.req(
            Method::POST,
            &format!("/scheduler/plans/{id}/load"),
            Some(self.client.inner.timeout),
        )?;
        Client::decode(self.client.send(request).await?).await
    }

    /// `DELETE /scheduler/plans/{id}`: the projects stay.
    pub async fn delete_plan(&self, id: Uuid) -> Result<(), ClientError> {
        let request = self.client.req(
            Method::DELETE,
            &format!("/scheduler/plans/{id}"),
            Some(self.client.inner.timeout),
        )?;
        self.client.send(request).await?;
        Ok(())
    }

    /// `PUT /scheduler/pin`: run `target` first the next time it is ready.
    pub async fn pin(&self, target: Uuid) -> Result<SchedulerStatus, ClientError> {
        self.client
            .send_json(
                Method::PUT,
                "/scheduler/pin",
                &TargetRequest { target_id: target },
            )
            .await
    }

    /// `DELETE /scheduler/pin`.
    pub async fn clear_pin(&self) -> Result<SchedulerStatus, ClientError> {
        let request = self.client.req(
            Method::DELETE,
            "/scheduler/pin",
            Some(self.client.inner.timeout),
        )?;
        Client::decode(self.client.send(request).await?).await
    }

    /// `POST /scheduler/skip`: skip `target` for the current night.
    pub async fn skip(&self, target: Uuid) -> Result<SchedulerStatus, ClientError> {
        self.client
            .send_json(
                Method::POST,
                "/scheduler/skip",
                &TargetRequest { target_id: target },
            )
            .await
    }
}
