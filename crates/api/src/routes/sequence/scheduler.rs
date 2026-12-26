// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Translate one scheduler decision at a time into ordinary sequence nodes.

use ferrosky_app::CoreHandle;
use ferrosky_core::CancellationToken;
use ferrosky_proto::CaptureResult;
use ferrosky_scheduler::{
    engine::VisitEnd,
    planner::{Decision, WaitReason},
};
use ferrosky_sequencer::{
    Node,
    build::{BuildOptions, ExposurePlan, SchedulerContainerParams, TargetSpec, build_target},
    runtime::RunStatus,
};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

#[derive(Default)]
struct State {
    // A decision crossing the boundary between the outer container and
    // the visit must be consumed exactly once, including a one-shot pin.
    pending: Option<Decision>,
    visit: Option<Uuid>,
    capture: Option<(Uuid, Uuid)>,
    started: bool,
}

#[derive(Default)]
pub(super) struct Session(Mutex<State>);

fn params(node: &Node) -> Result<SchedulerContainerParams, String> {
    let params = SchedulerContainerParams::deserialize(Value::Object(node.params.clone()))
        .map_err(|e| e.to_string())?;
    params.validate().map_err(|e| e.to_string())?;
    Ok(params)
}

fn check(node: &Node, in_scheduler: bool) -> Result<bool, String> {
    if !node.enabled {
        return Ok(false);
    }
    let scheduler = node.kind == "container.scheduler";
    if scheduler {
        if in_scheduler {
            return Err("night schedulers cannot be nested".into());
        }
        params(node)?;
    }
    if matches!(
        node.kind.as_str(),
        "container.schedulerVisit" | "condition.schedulerVisit"
    ) && !in_scheduler
    {
        return Err("a scheduler visit requires an enclosing scheduler".into());
    }
    let mut found = scheduler;
    for child in node
        .items
        .iter()
        .chain(&node.conditions)
        .chain(&node.triggers)
    {
        found |= check(child, in_scheduler || scheduler)?;
    }
    if scheduler && !node.items.is_empty() {
        return Err("a scheduler generates its own visits. Load a plan without run history".into());
    }
    Ok(found)
}

impl Session {
    pub(super) fn prepare(&self, core: &CoreHandle, root: &Node) -> Result<(), String> {
        if check(root, false)? {
            let profile = core.profiles().active();
            let site = &profile.settings.site;
            if !(-90.0..=90.0).contains(&site.latitude_deg)
                || !site.longitude_deg.is_finite()
                || !site.elevation_m.is_finite()
            {
                return Err("the scheduler requires a valid observing site".into());
            }
            if !core
                .scheduler()
                .projects()
                .projects
                .iter()
                .any(|s| s.project.enabled)
            {
                return Err("the scheduler requires an enabled project".into());
            }
        }
        *self.0.lock() = State::default();
        Ok(())
    }

    pub(super) fn retention(core: &CoreHandle, node: &Node) -> usize {
        let default = core.profiles().active().settings.scheduler.retain_children;
        node.params
            .get("retainChildren")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(default as usize)
            .clamp(10, 1000)
    }

    pub(super) async fn next(
        &self,
        core: &CoreHandle,
        container: &Node,
    ) -> Result<Option<Node>, String> {
        let outer = container.kind == "container.scheduler";
        if !outer && container.kind != "container.schedulerVisit" {
            return Ok(None);
        }
        let service = core.scheduler();
        let pending = {
            let mut state = self.0.lock();
            state.started = true;
            state.pending.take()
        };
        let pending =
            pending.filter(|d| !matches!(d, Decision::Exposure { .. }) || service.visit_valid());
        let cached = pending.is_some();
        let decision = match pending {
            Some(d) => d,
            None => service.next().await.map_err(|e| e.to_string())?.decision,
        };
        if !outer {
            if let Decision::Exposure {
                target_id,
                new_visit,
                project_id,
                ..
            } = &decision
                && (cached || !new_visit)
                && self.0.lock().visit == Some(*target_id)
            {
                let frame = exposure(&decision)?;
                self.0.lock().capture = Some((frame.id, *project_id));
                return Ok(Some(frame));
            }
            self.0.lock().pending = Some(decision);
            return Ok(None);
        }
        let options = params(container)?;
        match &decision {
            Decision::Done => Ok(None),
            Decision::Wait { until, reason, .. } => {
                let profile = core.profiles().active();
                let settings = &profile.settings.scheduler;
                let seconds = until
                    .duration_since(core.clock().now())
                    .as_secs_f64()
                    .clamp(
                        0.1,
                        f64::from(options.idle_wait_max_s.unwrap_or(settings.idle_wait_max_s)),
                    );
                Ok(Some(wait(seconds, *reason, settings.park_on_wait)))
            }
            Decision::Exposure {
                target_id,
                target_name,
                coordinates,
                rotation_deg,
                ..
            } => {
                let mut visit = Node::new("container.schedulerVisit");
                visit.conditions.push(Node::new("condition.schedulerVisit"));
                if let Some(retain) = options.retain_children {
                    visit.params.insert("retainChildren".into(), json!(retain));
                }
                let target = TargetSpec {
                    name: target_name.clone(),
                    coordinates: Some(*coordinates),
                    rotation_deg: *rotation_deg,
                    plan: ExposurePlan::default(),
                };
                let child =
                    build_target(&target, &BuildOptions::from(&options.target_options), visit)
                        .map_err(|e| e.to_string())?;
                let mut state = self.0.lock();
                state.visit = Some(*target_id);
                state.pending = Some(decision);
                Ok(Some(child))
            }
        }
    }

    pub(super) async fn booked(
        &self,
        core: &CoreHandle,
        node: Uuid,
        result: &Value,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let Some((_, project)) = self.0.lock().capture.take_if(|(id, _)| *id == node) else {
            return Ok(());
        };
        let image = CaptureResult::deserialize(result)
            .map_err(|e| e.to_string())?
            .image_id
            .ok_or("scheduled capture returned no image")?;
        let booked = async {
            while !core.scheduler().frame_booked(project, image) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        tokio::select! {
            ()=cancel.cancelled()=>Ok(()),
            result=tokio::time::timeout(Duration::from_secs(30),booked)=> result.map_err(|_|format!("scheduler did not book image {image}")),
        }
    }

    pub(super) fn finish(&self, core: &CoreHandle, status: RunStatus) {
        if std::mem::take(&mut *self.0.lock()).started {
            core.scheduler().end_visit(match status {
                RunStatus::Failed => VisitEnd::Failed,
                RunStatus::Finished => VisitEnd::Complete,
                _ => VisitEnd::Stopped,
            });
        }
    }
}

fn exposure(decision: &Decision) -> Result<Node, String> {
    let Decision::Exposure {
        exposure_s,
        filter,
        gain,
        offset,
        binning,
        target_name,
        ..
    } = decision
    else {
        return Err("expected an exposure".into());
    };
    let mut node = Node::new("imaging.takeExposure");
    node.params = serde_json::from_value(json!({"type":"light","count":1,"save":true,
        "exposureS":exposure_s,"filter":filter,"gain":gain,"offset":offset,
        "binning":binning,"targetName":target_name}))
    .map_err(|e| e.to_string())?;
    node.params.retain(|_, value| !value.is_null());
    Ok(node)
}

fn wait(seconds: f64, reason: WaitReason, park: bool) -> Node {
    let mut wait = Node::new("utility.wait");
    wait.params.insert("durationS".into(), json!(seconds));
    wait.params.insert("reason".into(), json!(reason));
    if park && seconds > 600. {
        let mut group = Node::new("container.sequential");
        group.items = vec![Node::new("mount.park"), wait, Node::new("mount.unpark")];
        group
    } else {
        wait
    }
}
