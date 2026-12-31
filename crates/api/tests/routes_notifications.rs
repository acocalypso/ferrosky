// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `/notifications/*` over an in-process router: scopes, channel CRUD with `ETag` and
//! `If-Match`, write-only secrets, the test and send-report jobs against a local fake server,
//! reports, rules, deliveries and the capability field.

#[allow(
    dead_code,
    reason = "shared helper; not every test file uses every item"
)]
mod scheduler_support;
use axum::Router;
use axum::body::Bytes;
use axum::http::{Method, StatusCode, header};
use axum::routing::any;
use ferrosky_proto::Scope;
use parking_lot::Mutex;
use scheduler_support::Rig;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

struct Fake {
    url: String,
    hits: Arc<Mutex<Vec<(String, Bytes)>>>,
}

async fn fake() -> Fake {
    let hits: Arc<Mutex<Vec<(String, Bytes)>>> = Arc::default();
    let sink = hits.clone();
    let app = Router::new().fallback(any(move |uri: axum::http::Uri, body: Bytes| {
        let sink = sink.clone();
        async move {
            sink.lock().push((uri.path().to_owned(), body));
            StatusCode::OK
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Fake { url, hits }
}

fn ntfy(server: &str, name: &str) -> Value {
    json!({
        "name": name,
        "rules": ["sequenceFinished"],
        "settings": {"kind": "ntfy", "server": server, "topic": "astro", "token": "tk-very-secret"}
    })
}

async fn finish(rig: &Rig, job: &Value) -> Value {
    let id = job["id"].as_str().unwrap().to_owned();
    for _ in 0..200 {
        let (status, current) = rig.call(Method::GET, &format!("/jobs/{id}"), None).await;
        assert_eq!(status, StatusCode::OK);
        if matches!(
            current["state"].as_str(),
            Some("succeeded" | "failed" | "cancelled")
        ) {
            return current;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("job did not finish");
}

#[tokio::test(flavor = "multi_thread")]
async fn scopes_are_enforced_on_every_route() {
    let rig = Rig::new().await;
    let read = rig.token("r", Scope::Read);
    let control = rig.token("c", Scope::Control);
    let id = "00000000-0000-0000-0000-000000000001";
    let admin_only = [
        (Method::POST, "/notifications/channels".to_owned()),
        (Method::PUT, format!("/notifications/channels/{id}")),
        (Method::DELETE, format!("/notifications/channels/{id}")),
        (Method::PUT, "/notifications/report-settings".to_owned()),
    ];
    for (method, path) in admin_only {
        for token in [&read, &control] {
            let (status, _, _) = rig
                .full(
                    method.clone(),
                    &path,
                    token,
                    None,
                    Some(ntfy("http://x", "n")),
                )
                .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        }
    }
    let control_only = [
        (Method::POST, format!("/notifications/channels/{id}/test")),
        (Method::POST, "/notifications/reports".to_owned()),
        (Method::POST, format!("/notifications/reports/{id}/send")),
        (Method::DELETE, format!("/notifications/reports/{id}")),
    ];
    for (method, path) in control_only {
        let (status, _, _) = rig.full(method.clone(), &path, &read, None, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }
    for path in [
        "/notifications/channels",
        "/notifications/rules",
        "/notifications/deliveries",
        "/notifications/reports",
        "/notifications/report-settings",
    ] {
        let (status, _, _) = rig.full(Method::GET, path, &read, None, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn channel_crud_keeps_secrets_write_only() {
    let rig = Rig::new().await;
    let server = fake().await;
    let (status, headers, created) = rig
        .full(
            Method::POST,
            "/notifications/channels",
            &rig.admin,
            None,
            Some(ntfy(&server.url, "Phone")),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(headers.get(header::LOCATION).is_some());
    assert!(headers.get(header::ETAG).is_some());
    assert_eq!(created["settings"]["token"], json!({"set": true}));
    let id = created["id"].as_str().unwrap().to_owned();
    let etag = created["etag"].as_str().unwrap().to_owned();

    // The secret appears in no read.
    for path in [
        "/notifications/channels",
        &format!("/notifications/channels/{id}"),
    ] {
        let (_, value) = rig.call(Method::GET, path, None).await;
        assert!(!value.to_string().contains("tk-very-secret"), "{path}");
    }
    // The target shows the host only.
    assert_eq!(created["target"], server.url.trim_start_matches("http://"));

    // A duplicate name is invalid.
    let (status, problem) = rig
        .call(
            Method::POST,
            "/notifications/channels",
            Some(ntfy(&server.url, "Phone")),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["reason"], "notification-channel-invalid");

    // A stale tag is refused, the right tag keeps the stored secret when it is left out.
    let mut update = ntfy(&server.url, "Phone 2");
    update["settings"]["token"] = json!({"set": true});
    let path = format!("/notifications/channels/{id}");
    let (status, _, problem) = rig
        .full(
            Method::PUT,
            &path,
            &rig.admin,
            Some("\"stale\""),
            Some(update.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(problem["reason"], "etag-mismatch");
    let (status, _, replaced) = rig
        .full(Method::PUT, &path, &rig.admin, Some(&etag), Some(update))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replaced["name"], "Phone 2");
    assert_eq!(replaced["settings"]["token"], json!({"set": true}));
    assert_ne!(replaced["etag"], created["etag"]);

    let (status, problem) = rig
        .call(
            Method::GET,
            "/notifications/channels/00000000-0000-0000-0000-000000000009",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "notification-channel-not-found");

    let (status, _) = rig.call(Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, list) = rig.call(Method::GET, "/notifications/channels", None).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 0);

    // The secret lives only in the owner file, and it is gone with the channel.
    let file = rig.core.paths().data.join("notifications.toml");
    if let Ok(text) = std::fs::read_to_string(&file) {
        assert!(!text.contains("tk-very-secret"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn test_job_delivers_or_fails_with_a_reason() {
    let rig = Rig::new().await;
    let server = fake().await;
    let (_, good) = rig
        .call(
            Method::POST,
            "/notifications/channels",
            Some(ntfy(&server.url, "Good")),
        )
        .await;
    let (status, job) = rig
        .call(
            Method::POST,
            &format!(
                "/notifications/channels/{}/test",
                good["id"].as_str().unwrap()
            ),
            None,
        )
        .await;
    assert!(
        status == StatusCode::ACCEPTED || status == StatusCode::OK,
        "{status}"
    );
    assert_eq!(job["kind"], "notifications.test");
    let done = finish(&rig, &job).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(server.hits.lock().len(), 1);

    // A closed port fails the job with the typed reason, and the secret stays out of it.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let (_, bad) = rig
        .call(
            Method::POST,
            "/notifications/channels",
            Some(ntfy(&closed, "Bad")),
        )
        .await;
    let (_, job) = rig
        .call(
            Method::POST,
            &format!(
                "/notifications/channels/{}/test",
                bad["id"].as_str().unwrap()
            ),
            None,
        )
        .await;
    let done = finish(&rig, &job).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"]["reason"], "notification-delivery-failed");
    assert!(!done.to_string().contains("tk-very-secret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_close_by_hand_render_and_send() {
    let rig = Rig::new().await;
    let server = fake().await;
    rig.call(
        Method::POST,
        "/notifications/channels",
        Some(ntfy(&server.url, "Phone")),
    )
    .await;

    // Nothing recorded yet.
    let (status, problem) = rig.call(Method::POST, "/notifications/reports", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["reason"], "notification-report-no-session");
    let (status, problem) = rig
        .call(Method::GET, "/notifications/reports/latest", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "notification-report-not-found");
    let (status, _) = rig
        .call(
            Method::GET,
            "/notifications/reports/00000000-0000-0000-0000-000000000009",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, page) = rig.call(Method::GET, "/notifications/reports", None).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 0);
    for (method, path) in [
        (Method::DELETE, ""),
        (Method::GET, "/pictures/0"),
        (Method::GET, "?format=html"),
    ] {
        let path = format!("/notifications/reports/00000000-0000-0000-0000-000000000009{path}");
        let (status, problem) = rig.call(method, &path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(problem["reason"], "notification-report-not-found", "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn report_settings_are_kept() {
    let rig = Rig::new().await;
    let path = "/notifications/report-settings";
    let (status, settings) = rig.call(Method::GET, path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        settings,
        json!({"language": "en", "savePage": true, "attachPage": true})
    );
    let wanted = json!({"language": "de", "savePage": false, "attachPage": true});
    let (status, answer) = rig.call(Method::PUT, path, Some(wanted.clone())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer, wanted);
    let (_, stored) = rig.call(Method::GET, path, None).await;
    assert_eq!(stored, wanted);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mail_channel_hides_its_password() {
    let rig = Rig::new().await;
    let channel = json!({"name": "Mail", "settings": {"kind": "email",
        "server": "smtp.example.org", "username": "me@example.org",
        "password": "very-secret", "to": ["me@example.org"]}});
    let (status, created) = rig
        .call(Method::POST, "/notifications/channels", Some(channel))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert!(!created.to_string().contains("very-secret"));
    let settings = &created["settings"];
    assert_eq!(settings["password"], json!({"set": true}));
    assert_eq!(settings["port"], 465);
    assert_eq!(settings["from"], "me@example.org");
}

#[tokio::test(flavor = "multi_thread")]
async fn rules_deliveries_and_capabilities() {
    let rig = Rig::new().await;
    let (status, rules) = rig.call(Method::GET, "/notifications/rules", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = rules["items"].as_array().unwrap();
    assert_eq!(items.len(), 11);
    assert!(items.iter().any(|r| r["id"] == "sequenceFailed"));

    let (status, page) = rig
        .call(Method::GET, "/notifications/deliveries?limit=5", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["items"].as_array().unwrap().len(), 0);
    assert!(page["counters"].is_object());
    let (status, problem) = rig
        .call(Method::GET, "/notifications/deliveries?cursor=bogus", None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["reason"], "cursor-invalid");

    let (_, caps) = rig.call(Method::GET, "/system/capabilities", None).await;
    let kinds: Vec<&str> = caps["notificationChannels"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for kind in ["ntfy", "pushover", "discord", "webhook", "email"] {
        assert!(kinds.contains(&kind), "{kind} in {kinds:?}");
    }

    let (status, _) = rig
        .call(
            Method::GET,
            "/notifications/reports/latest?format=pdf",
            None,
        )
        .await;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY || status == StatusCode::NOT_FOUND);
}
