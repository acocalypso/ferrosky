// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `/scheduler/*` over an in-process router on the night of 2027-03-20 at the default site:
//! project CRUD with `ETag` and `If-Match`, priorities, scopes, evaluate with reasons, a preview
//! without side effects, pin and skip, and a reason on every refusal.

mod scheduler_support;
use axum::http::{Method, StatusCode, header};
use ferrosky_proto::Scope;
use scheduler_support::{Rig, project};
use serde_json::json;
use std::path::Path;
use uuid::Uuid;

fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push((
                    path.display().to_string(),
                    std::fs::read(&path).unwrap_or_default(),
                ));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out.sort();
    out
}

#[tokio::test]
async fn crud_with_etag_and_stale_if_match() {
    let rig = Rig::new().await;
    let (status, headers, created) = rig
        .full(
            Method::POST,
            "/scheduler/projects",
            &rig.admin,
            None,
            Some(project("M81")),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let etag = headers[header::ETAG].to_str().unwrap().to_owned();
    let id = created["project"]["id"].as_str().unwrap().to_owned();
    assert!(
        headers[header::LOCATION]
            .to_str()
            .unwrap()
            .ends_with(&format!("/scheduler/projects/{id}"))
    );
    assert_eq!(created["project"]["rank"], 0);

    let (status, headers, got) = rig
        .full(
            Method::GET,
            &format!("/scheduler/projects/{id}"),
            &rig.admin,
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::ETAG].to_str().unwrap(), etag);
    assert_eq!(got["revision"], created["revision"]);

    let mut edited = got["project"].clone();
    edited["name"] = json!("M81 edited");
    let (status, headers, replaced) = rig
        .full(
            Method::PUT,
            &format!("/scheduler/projects/{id}"),
            &rig.admin,
            Some(&etag),
            Some(edited.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    assert_ne!(headers[header::ETAG].to_str().unwrap(), etag);
    assert_eq!(replaced["project"]["name"], "M81 edited");

    let (status, _, problem) = rig
        .full(
            Method::PUT,
            &format!("/scheduler/projects/{id}"),
            &rig.admin,
            Some(&etag),
            Some(edited),
        )
        .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(problem["reason"], "scheduler-project-changed");

    let (status, list) = rig.call(Method::GET, "/scheduler/projects", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["projects"].as_array().unwrap().len(), 1);
    assert_eq!(list["unreadable"], json!([]));

    let (status, _, _) = rig
        .full(
            Method::DELETE,
            &format!("/scheduler/projects/{id}"),
            &rig.admin,
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, problem) = rig
        .call(Method::GET, &format!("/scheduler/projects/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "scheduler-project-not-found");
}

#[tokio::test]
async fn invalid_project_names_the_pointer() {
    let rig = Rig::new().await;
    let mut bad = project("");
    bad["targets"][0]["goals"][0]["wanted"] = json!(0);
    let (status, problem) = rig
        .call(Method::POST, "/scheduler/projects", Some(bad))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let pointers: Vec<&str> = problem["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["pointer"].as_str().unwrap())
        .collect();
    assert!(pointers.contains(&"/name"), "{pointers:?}");
    assert!(
        pointers.iter().any(|p| p.ends_with("/wanted")),
        "{pointers:?}"
    );
}

#[tokio::test]
async fn priorities_take_a_permutation() {
    let rig = Rig::new().await;
    let mut ids = Vec::new();
    for name in ["A", "B", "C"] {
        let (_, created) = rig
            .call(Method::POST, "/scheduler/projects", Some(project(name)))
            .await;
        ids.push(created["project"]["id"].as_str().unwrap().to_owned());
    }
    let order = json!({"order": [ids[2], ids[0], ids[1]]});
    let (status, list) = rig
        .call(Method::PUT, "/scheduler/priorities", Some(order))
        .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let names: Vec<&str> = list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["project"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["C", "A", "B"]);
    let (status, problem) = rig
        .call(
            Method::PUT,
            "/scheduler/priorities",
            Some(json!({"order": [ids[0], ids[0], ids[1]]})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"][0]["pointer"], "/order");
    assert_eq!(problem["reason"], "scheduler-order-invalid");
}

#[tokio::test]
async fn scopes_are_enforced() {
    let rig = Rig::new().await;
    let read = rig.token("reader", Scope::Read);
    let control = rig.token("controller", Scope::Control);
    let (status, _, _) = rig
        .full(
            Method::POST,
            "/scheduler/projects",
            &read,
            None,
            Some(project("M81")),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = rig
        .full(Method::GET, "/scheduler/projects", &read, None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = rig
        .full(
            Method::POST,
            "/scheduler/preview",
            &read,
            None,
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = rig
        .full(
            Method::POST,
            "/scheduler/projects",
            &control,
            None,
            Some(project("M81")),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _, _) = rig
        .full(Method::GET, "/scheduler", "Bearer nope", None, None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn evaluate_returns_reasons() {
    let rig = Rig::new().await;
    let (_, created) = rig
        .call(Method::POST, "/scheduler/projects", Some(project("M81")))
        .await;
    let (status, outcome) = rig
        .call(Method::POST, "/scheduler/evaluate", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::OK, "{outcome}");
    assert_eq!(outcome["decision"]["kind"], "exposure");
    assert_eq!(outcome["decision"]["exposureS"], 120.0);

    // Disabled: the rejection row carries a tagged reason.
    let mut off = created["project"].clone();
    off["enabled"] = json!(false);
    let id = created["project"]["id"].as_str().unwrap();
    let (status, _) = rig
        .call(Method::PUT, &format!("/scheduler/projects/{id}"), Some(off))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, outcome) = rig
        .call(Method::POST, "/scheduler/evaluate", Some(json!({})))
        .await;
    assert_eq!(outcome["decision"]["kind"], "done");
    assert_eq!(
        outcome["rejections"][0]["reason"],
        json!({"kind": "disabled"})
    );

    // Before dark the planner waits for twilight.
    let mut on = created["project"].clone();
    on["enabled"] = json!(true);
    let _ = rig
        .call(Method::PUT, &format!("/scheduler/projects/{id}"), Some(on))
        .await;
    let (_, outcome) = rig
        .call(
            Method::POST,
            "/scheduler/evaluate",
            Some(json!({"at": "2027-03-20T18:00:00Z"})),
        )
        .await;
    assert_eq!(outcome["decision"]["kind"], "wait", "{outcome}");
    assert_eq!(outcome["decision"]["reason"], "twilight");
    let later = outcome["rejections"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["reason"]["kind"] == "visibleLater" && row["reason"]["at"].is_string());
    assert!(later, "{outcome}");
}

#[tokio::test]
async fn preview_has_no_side_effects() {
    let rig = Rig::new().await;
    rig.call(Method::POST, "/scheduler/projects", Some(project("M81")))
        .await;
    let root = rig.core.paths().data.join("scheduler");
    let mut events = rig.core.bus().subscribe();
    let files = tree(&root);
    assert_ne!(files.len(), 0);
    let (status, plan) = rig
        .call(
            Method::POST,
            "/scheduler/preview",
            Some(json!({"at": "2027-03-20T20:00:00Z"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_ne!(plan["blocks"].as_array().unwrap().len(), 0);
    assert!(plan["estimates"].is_array());
    assert_eq!(plan["first"]["decision"]["kind"], "exposure");
    assert_eq!(tree(&root), files, "the store is untouched");
    // Drain the events the project creation published, then check the preview added none.
    while events.try_recv().is_ok() {}
    let _ = rig
        .call(Method::POST, "/scheduler/preview", Some(json!({})))
        .await;
    assert!(events.try_recv().is_err(), "no event from a preview");
    let (_, status) = rig.call(Method::GET, "/scheduler", None).await;
    assert_eq!(status["running"], false);
    assert!(status["visit"].is_null());
}

#[tokio::test]
async fn pin_skip_and_refusals_carry_reasons() {
    let rig = Rig::new().await;
    let (status, problem) = rig.call(Method::GET, "/scheduler/decision", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "scheduler-no-decision");

    let unknown = Uuid::now_v7();
    for (method, path) in [
        (Method::PUT, "/scheduler/pin"),
        (Method::POST, "/scheduler/skip"),
    ] {
        let (status, problem) = rig
            .call(method, path, Some(json!({"targetId": unknown})))
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(problem["reason"], "scheduler-target-not-found");
    }

    let (_, created) = rig
        .call(Method::POST, "/scheduler/projects", Some(project("M81")))
        .await;
    let id = created["project"]["id"].as_str().unwrap();
    let target = created["project"]["targets"][0]["id"].as_str().unwrap();
    let (status, state) = rig
        .call(
            Method::PUT,
            "/scheduler/pin",
            Some(json!({"targetId": target})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["pinNext"], target);
    let (_, state) = rig.call(Method::DELETE, "/scheduler/pin", None).await;
    assert!(state["pinNext"].is_null());
    let (_, state) = rig
        .call(
            Method::POST,
            "/scheduler/skip",
            Some(json!({"targetId": target})),
        )
        .await;
    assert_eq!(state["skipped"], json!([target]));

    let (status, problem) = rig
        .call(
            Method::PATCH,
            &format!("/scheduler/projects/{id}/frames/{unknown}"),
            Some(json!({"grade": "rejected"})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "scheduler-frame-not-found");

    let (status, problem) = rig
        .call(
            Method::GET,
            &format!("/scheduler/projects/{unknown}/progress"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "scheduler-project-not-found");

    let (status, page) = rig
        .call(
            Method::GET,
            &format!("/scheduler/projects/{id}/frames?limit=10"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["frames"], json!([]));
    let (status, problem) = rig
        .call(
            Method::GET,
            &format!("/scheduler/projects/{id}/frames?limit=501"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"][0]["pointer"], "/limit");
    let (status, progress) = rig
        .call(
            Method::GET,
            &format!("/scheduler/projects/{id}/progress"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(progress[0]["percent"], 0.0);
}

#[tokio::test]
async fn invalid_profile_setting_is_a_scheduler_pointer() {
    let rig = Rig::new().await;
    let id = rig.core.profiles().active().id;
    rig.core
        .profiles()
        .update_settings(id, |settings| {
            settings.scheduler.default_project = Some(json!({"name": ""}));
        })
        .unwrap();
    let (status, problem) = rig
        .call(Method::POST, "/scheduler/evaluate", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        problem["errors"][0]["pointer"]
            .as_str()
            .unwrap()
            .starts_with("/scheduler/defaultProject")
    );
}

#[tokio::test]
async fn scheduler_project_limit_has_a_reason() {
    let rig = Rig::new().await;
    for i in 0..ferrosky_scheduler::validate::MAX_PROJECTS {
        let p = serde_json::from_value(project(&format!("field {i}"))).unwrap();
        rig.core.scheduler().create_project(p).await.unwrap();
    }
    let (status, problem) = rig
        .call(
            Method::POST,
            "/scheduler/projects",
            Some(project("overflow")),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["reason"], "scheduler-project-limit");
}

/// Save, change, load: the plan returns as saved, others are switched off, nothing is lost.
#[tokio::test]
async fn night_plans_are_saved_loaded_and_deleted() {
    let rig = Rig::new().await;
    let (status, problem) = rig
        .call(
            Method::POST,
            "/scheduler/plans",
            Some(json!({"name": "Spring"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["reason"], "scheduler-plan-empty");

    let (_, first) = rig
        .call(Method::POST, "/scheduler/projects", Some(project("M81")))
        .await;
    let (status, saved) = rig
        .call(
            Method::POST,
            "/scheduler/plans",
            Some(json!({"name": " Spring "})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["name"], "Spring");
    let (_, again) = rig
        .call(
            Method::POST,
            "/scheduler/plans",
            Some(json!({"name": "spring"})),
        )
        .await;
    assert_eq!(again["id"], saved["id"], "the same name replaces the plan");

    let first_id = first["project"]["id"].as_str().unwrap();
    rig.call(
        Method::DELETE,
        &format!("/scheduler/projects/{first_id}"),
        None,
    )
    .await;
    rig.call(Method::POST, "/scheduler/projects", Some(project("M42")))
        .await;
    let plan = saved["id"].as_str().unwrap();
    let (status, list) = rig
        .call(Method::POST, &format!("/scheduler/plans/{plan}/load"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let projects = list["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0]["project"]["id"], first_id);
    assert_eq!(projects[0]["project"]["enabled"], true);
    assert_eq!(projects[1]["project"]["name"], "M42");
    assert_eq!(projects[1]["project"]["enabled"], false);

    let path = format!("/scheduler/plans/{plan}");
    let (status, _) = rig.call(Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, problem) = rig.call(Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "scheduler-plan-not-found");
}

/// The example is saved, not loaded, and has four targets.
#[tokio::test]
async fn the_example_plan_has_four_targets() {
    let rig = Rig::new().await;
    for _ in 0..2 {
        let (status, plan) = rig
            .call(
                Method::POST,
                "/scheduler/plans/example",
                Some(json!({"name": "Example night"})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{plan}");
        assert_eq!(plan["targets"].as_array().unwrap().len(), 4);
        let id = plan["id"].as_str().unwrap();
        rig.call(Method::POST, &format!("/scheduler/plans/{id}/load"), None)
            .await;
    }
    let (_, list) = rig.call(Method::GET, "/scheduler/projects", None).await;
    assert_eq!(list["projects"].as_array().unwrap().len(), 1);
    let (_, plans) = rig.call(Method::GET, "/scheduler/plans", None).await;
    assert_eq!(plans.as_array().unwrap().len(), 1);
}
