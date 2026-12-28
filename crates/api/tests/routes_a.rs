// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! System, job, prompt and profile routes through the assembled API.

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, Event, InstanceIdentity, ProfileEvent,
    config::DaemonConfig,
    jobs::{JobOutcome, JobSpec},
    logging,
    paths::Roots,
    prompt::PromptKind,
    shutdown::shutdown,
    tokens::TokenStore,
};
use ferrosky_proto::Scope;
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;
use uuid::Uuid;

struct Rig {
    _root: tempfile::TempDir,
    core: CoreHandle,
    app: Router,
}

#[tokio::test]
async fn indi_snapshot_is_empty_without_a_provider_and_host_power_is_disabled() {
    let rig = Rig::new().await;
    let empty = rig
        .request(Method::GET, "/indi/properties?device=Mount", None, &[])
        .await;
    assert_eq!(empty.status(), StatusCode::OK);
    let body = empty.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({ "items": [], "nextCursor": null })
    );
    for path in ["/system/host/shutdown", "/system/host/reboot"] {
        let reply = rig.request(Method::POST, path, None, &[]).await;
        assert_eq!(reply.status(), StatusCode::FORBIDDEN);
    }
    let restart = rig
        .request(Method::POST, "/system/restart", None, &[])
        .await;
    assert_eq!(restart.status(), StatusCode::ACCEPTED);
    assert!(rig.core.shutdown_token().is_cancelled());
    shutdown(&rig.core, Duration::from_secs(1)).await;
}

impl Rig {
    async fn new() -> Self {
        Self::with_config(DaemonConfig::default()).await
    }

    async fn with_config(config: DaemonConfig) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Roots::under(root.path()).paths("routes-a");
        paths.ensure_dirs().unwrap();
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "routes-a".to_owned(),
                id: Uuid::now_v7(),
                port: 7420,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self {
            _root: root,
            core,
            app,
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Response {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                42_000,
            ))));
        if body.is_some() && !headers.iter().any(|(key, _)| *key == "content-type") {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        for (key, value) in headers {
            req = req.header(*key, *value);
        }
        self.app
            .clone()
            .oneshot(
                req.body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn get(&self, path: &str) -> Response {
        self.request(Method::GET, path, None, &[]).await
    }

    async fn stop(&self) {
        shutdown(&self.core, Duration::from_secs(3)).await;
    }
}

async fn json_body(response: Response, expected: StatusCode) -> Value {
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn client_data_routes_accept_json_and_enforce_scope_and_etags() {
    let rig = Rig::new().await;
    let path = "/client-data/viewer.layout/Panel.order";
    assert_eq!(rig.get(path).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        rig.get("/client-data/Viewer/key").await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        rig.get("/client-data/viewer/%2Fescape").await.status(),
        StatusCode::BAD_REQUEST
    );

    let reader = rig
        .core
        .tokens()
        .create("reader", Scope::Read, None)
        .unwrap();
    let bearer = format!("Bearer {reader}");
    let rejected = rig
        .request(
            Method::PUT,
            path,
            Some(Value::Null),
            &[("authorization", &bearer)],
        )
        .await;
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);

    let data = json!([1, 2, {"columns": 3}]);
    let created = rig
        .request(Method::PUT, path, Some(data.clone()), &[])
        .await;
    let original_tag = created.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert_eq!(json_body(created, StatusCode::OK).await, data);

    let read = rig
        .request(Method::GET, path, None, &[("authorization", &bearer)])
        .await;
    assert_eq!(read.headers()[header::ETAG], original_tag);
    assert_eq!(json_body(read, StatusCode::OK).await, data);

    let updated = rig
        .request(
            Method::PUT,
            path,
            Some(Value::Null),
            &[("if-match", &original_tag)],
        )
        .await;
    let new_tag = updated.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert_ne!(original_tag, new_tag);
    assert_eq!(json_body(updated, StatusCode::OK).await, Value::Null);

    let stale = rig
        .request(Method::DELETE, path, None, &[("if-match", &original_tag)])
        .await;
    let error = json_body(stale, StatusCode::PRECONDITION_FAILED).await;
    assert_eq!(error["code"], "precondition-failed");
    assert_eq!(error["currentEtag"], new_tag);
    assert_eq!(
        json_body(rig.get(path).await, StatusCode::OK).await,
        Value::Null
    );

    let deleted = rig
        .request(Method::DELETE, path, None, &[("if-match", &new_tag)])
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert_eq!(rig.get(path).await.status(), StatusCode::NOT_FOUND);
    rig.stop().await;
}

#[tokio::test]
async fn site_route_updates_active_profile_and_notifies_settings_watchers() {
    let rig = Rig::new().await;
    let profile_id = rig.core.profiles().active().id;
    let first = rig.get("/site").await;
    let tag = first.headers()[header::ETAG].to_str().unwrap().to_owned();
    let mut site = json_body(first, StatusCode::OK).await;
    site["latitudeDeg"] = json!(95);
    let invalid = rig
        .request(
            Method::PUT,
            "/site",
            Some(site.clone()),
            &[("if-match", &tag)],
        )
        .await;
    assert_eq!(
        json_body(invalid, StatusCode::UNPROCESSABLE_ENTITY).await["errors"][0]["pointer"],
        "/latitudeDeg"
    );
    assert_eq!(rig.get("/site").await.headers()[header::ETAG], tag);

    site["latitudeDeg"] = json!(53.5);
    site["horizon"] = json!([{ "azimuthDeg": 45.0, "altitudeDeg": 13.5 }]);
    let mut events = rig.core.bus().subscribe();
    let updated = rig
        .request(
            Method::PUT,
            "/site",
            Some(site.clone()),
            &[("if-match", &tag)],
        )
        .await;
    let updated_tag = updated.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert_eq!(json_body(updated, StatusCode::OK).await, site);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let Event::Profile(ProfileEvent::SettingsChanged { id, pointers }) =
                    events.recv().await.unwrap().event
                {
                    break id == profile_id && pointers == ["/site/horizon", "/site/latitudeDeg"];
                }
            }
        })
        .await
        .unwrap()
    );

    // A matching site value in a different profile still has a different resource identity.
    let other = rig
        .core
        .profiles()
        .create("Identical", Some(profile_id))
        .unwrap();
    rig.core.profiles().activate(other.id).unwrap();
    let current = rig.get("/site").await;
    assert_ne!(current.headers()[header::ETAG], updated_tag);
    assert_eq!(json_body(current, StatusCode::OK).await, site);
    site["name"] = json!("Stale attempt");
    let stale = rig
        .request(
            Method::PUT,
            "/site",
            Some(site),
            &[("if-match", &updated_tag)],
        )
        .await;
    assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);
    assert_eq!(
        rig.core.profiles().active().settings.site.name,
        other.settings.site.name
    );
    rig.stop().await;
}

#[tokio::test]
async fn system_info_reports_the_configured_group_role() {
    let config = DaemonConfig {
        peers: Some(
            serde_json::from_value(
                json!({"group": "obs", "role": "leader", "expected": ["rig-b"]}),
            )
            .unwrap(),
        ),
        ..DaemonConfig::default()
    };
    let rig = Rig::with_config(config).await;
    let info = json_body(rig.get("/system/info").await, StatusCode::OK).await;
    assert_eq!(info["instance"]["role"], "leader");
    rig.stop().await;
}

#[tokio::test]
async fn system_information_and_shutdown_enforce_scope() {
    let rig = Rig::new().await;
    let health = json_body(rig.get("/system/health").await, StatusCode::OK).await;
    assert_eq!(health["status"], "ok");
    let info = json_body(rig.get("/system/info").await, StatusCode::OK).await;
    assert_eq!(info["instance"]["name"], "routes-a");
    assert_eq!(info["instance"]["port"], 7420);
    assert!(
        info["hostname"]
            .as_str()
            .is_some_and(|name| !name.is_empty())
    );
    assert_eq!(info["instance"]["role"], "standalone");
    assert!(info["features"].as_array().unwrap().contains(&json!("sim")));
    let time = json_body(rig.get("/system/time").await, StatusCode::OK).await;
    assert!(time["utc"].as_str().unwrap().ends_with('Z'));
    assert!(time["utcOffsetS"].is_i64());
    let logs = json_body(
        rig.get("/system/logs?level=trace&limit=1").await,
        StatusCode::OK,
    )
    .await;
    assert!(logs["items"].is_array());
    assert_eq!(
        rig.get("/system/logs?level=unknown").await.status(),
        StatusCode::BAD_REQUEST
    );

    let token = rig
        .core
        .tokens()
        .create("read", ferrosky_proto::Scope::Read, None)
        .unwrap();
    let bearer = format!("Bearer {token}");
    let forbidden = rig
        .request(
            Method::POST,
            "/system/shutdown",
            None,
            &[("authorization", &bearer)],
        )
        .await;
    assert_eq!(
        json_body(forbidden, StatusCode::FORBIDDEN).await["code"],
        "forbidden"
    );
    assert!(!rig.core.shutdown_token().is_cancelled());
    let accepted = rig
        .request(Method::POST, "/system/shutdown", None, &[])
        .await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    assert!(rig.core.shutdown_token().is_cancelled());
    rig.stop().await;
}

#[tokio::test]
async fn job_wait_pagination_and_cancellation() {
    let rig = Rig::new().await;
    let spec = || JobSpec {
        kind: "test.wait",
        resources: Vec::new(),
        preempt: false,
    };
    let (finish, done) = tokio::sync::oneshot::channel();
    let job = rig
        .core
        .jobs()
        .spawn(spec(), |_| async move {
            done.await.unwrap();
            JobOutcome::Succeeded(json!({"done":true}))
        })
        .unwrap();
    let cancellable = rig
        .core
        .jobs()
        .spawn(spec(), |ctx| async move {
            ctx.token.cancelled().await;
            JobOutcome::Cancelled
        })
        .unwrap();

    let url = format!("/jobs/{}", job.id);
    let first = json_body(
        rig.get("/jobs?kind=test.wait&limit=1").await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(first["items"][0]["id"], cancellable.id.to_string());
    let second = json_body(
        rig.get(&format!(
            "/jobs?kind=test.wait&limit=1&cursor={}",
            first["nextCursor"].as_str().unwrap()
        ))
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(second["items"][0]["id"], job.id.to_string());
    assert!(second["nextCursor"].is_null());
    assert_eq!(
        rig.get("/jobs?cursor=invalid").await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        json_body(rig.get("/jobs/missing").await, StatusCode::NOT_FOUND).await["code"],
        "job-not-found"
    );

    let get = rig.request(Method::GET, &url, None, &[("prefer", "wait=3")]);
    tokio::pin!(get);
    assert!(
        tokio::time::timeout(Duration::from_millis(15), &mut get)
            .await
            .is_err()
    );
    finish.send(()).unwrap();
    let finished = get.await;
    assert_eq!(finished.headers()["preference-applied"], "wait=3");
    assert_eq!(
        json_body(finished, StatusCode::OK).await["state"],
        "succeeded"
    );
    assert_eq!(
        rig.request(Method::DELETE, &url, None, &[]).await.status(),
        StatusCode::OK
    );

    let pending = format!("/jobs/{}", cancellable.id);
    assert_eq!(
        rig.request(Method::DELETE, &pending, None, &[])
            .await
            .status(),
        StatusCode::ACCEPTED
    );
    let cancelled = rig
        .request(Method::GET, &pending, None, &[("prefer", "wait=3")])
        .await;
    assert_eq!(
        json_body(cancelled, StatusCode::OK).await["state"],
        "cancelled"
    );
    rig.stop().await;
}

#[tokio::test]
async fn prompts_reject_invalid_answers_and_close_after_answer() {
    let rig = Rig::new().await;
    let core = rig.core.clone();
    let prompt = tokio::spawn(async move {
        core.prompts()
            .ask(
                PromptKind::Choice,
                "Choose",
                "Choose a filter",
                vec!["L".to_owned(), "Ha".to_owned()],
                0,
                Duration::from_secs(5),
                &CancellationToken::new(),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while rig.core.prompts().open().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let open = json_body(rig.get("/prompts").await, StatusCode::OK).await;
    assert_eq!(open[0]["state"], "open");
    let path = format!("/prompts/{}/answer", open[0]["id"].as_str().unwrap());
    let invalid = rig
        .request(Method::POST, &path, Some(json!({"option": 2})), &[])
        .await;
    assert_eq!(
        json_body(invalid, StatusCode::UNPROCESSABLE_ENTITY).await["errors"][0]["pointer"],
        "/option"
    );
    let answer = rig
        .request(Method::POST, &path, Some(json!({"option": 1})), &[])
        .await;
    assert_eq!(json_body(answer, StatusCode::OK).await["state"], "answered");
    assert_eq!(prompt.await.unwrap(), 1);
    assert_eq!(
        rig.request(Method::POST, &path, Some(json!({"option": 0})), &[])
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    rig.stop().await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Single profile lifecycle across related routes.
async fn profile_lifecycle_uses_snapshot_etags_and_validates_settings() {
    let rig = Rig::new().await;
    let initial = rig.get("/profiles/active").await;
    let initial_etag = initial.headers()[header::ETAG].to_str().unwrap().to_owned();
    let active = json_body(initial, StatusCode::OK).await;
    let active_id = active["id"].as_str().unwrap();
    let profiles = json_body(rig.get("/profiles").await, StatusCode::OK).await;
    assert_eq!(profiles["items"][0]["id"], active_id);
    let created = rig
        .request(
            Method::POST,
            "/profiles",
            Some(json!({"name":"Backyard","cloneFrom":active_id})),
            &[],
        )
        .await;
    let location = created.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let created = json_body(created, StatusCode::CREATED).await;
    let new_id = created["id"].as_str().unwrap();
    let path = format!("/profiles/{new_id}");
    assert_eq!(location, format!("/api/v1{path}"));
    assert_eq!(created["settings"], active["settings"]);
    let loaded = rig.get(&path).await;
    let etag = loaded.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert_eq!(json_body(loaded, StatusCode::OK).await, created);

    let renamed = rig
        .request(
            Method::PATCH,
            &path,
            Some(json!({"name":"Field"})),
            &[("if-match", &etag)],
        )
        .await;
    assert_ne!(renamed.headers()[header::ETAG], etag);
    assert_eq!(json_body(renamed, StatusCode::OK).await["name"], "Field");
    let stale = rig
        .request(
            Method::PATCH,
            &path,
            Some(json!({"description":"stale"})),
            &[("if-match", &etag)],
        )
        .await;
    assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);
    let settings = format!("{path}/settings");
    let load = rig.get(&settings).await;
    let etag = load.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert_eq!(json_body(load, StatusCode::OK).await, active["settings"]);
    let patch_headers = [
        ("content-type", "application/merge-patch+json"),
        ("if-match", &etag),
    ];
    let invalid = rig
        .request(
            Method::PATCH,
            &settings,
            Some(json!({"site":{"latitudeDeg":100}})),
            &patch_headers,
        )
        .await;
    assert_eq!(
        json_body(invalid, StatusCode::UNPROCESSABLE_ENTITY).await["errors"][0]["pointer"],
        "/site/latitudeDeg"
    );
    let patch = json!({"site":{"latitudeDeg":51.25}});
    let updated = rig
        .request(
            Method::PATCH,
            &settings,
            Some(patch.clone()),
            &patch_headers,
        )
        .await;
    assert_ne!(updated.headers()[header::ETAG], etag);
    assert_eq!(
        json_body(updated, StatusCode::OK).await["site"]["latitudeDeg"],
        51.25
    );
    let stale = rig
        .request(Method::PATCH, &settings, Some(patch), &patch_headers)
        .await;
    assert_eq!(
        json_body(stale, StatusCode::PRECONDITION_FAILED).await["code"],
        "precondition-failed"
    );
    let schema = json_body(rig.get("/settings/schema").await, StatusCode::OK).await;
    assert_eq!(
        schema["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );

    let activated = rig
        .request(
            Method::PUT,
            "/profiles/active",
            Some(json!({"id":new_id})),
            &[("if-match", &initial_etag)],
        )
        .await;
    assert_eq!(json_body(activated, StatusCode::OK).await["active"], true);
    let stale_activation = rig
        .request(
            Method::PUT,
            "/profiles/active",
            Some(json!({"id":active_id})),
            &[("if-match", &initial_etag)],
        )
        .await;
    assert_eq!(stale_activation.status(), StatusCode::PRECONDITION_FAILED);
    assert_eq!(
        rig.request(Method::DELETE, &path, None, &[]).await.status(),
        StatusCode::CONFLICT
    );
    let old_path = format!("/profiles/{active_id}");
    assert_eq!(
        rig.request(Method::DELETE, &old_path, None, &[])
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(rig.get(&old_path).await.status(), StatusCode::NOT_FOUND);

    let events = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let result = json_body(
                rig.get("/events?after=0&topics=profile.*,settings.changed")
                    .await,
                StatusCode::OK,
            )
            .await;
            if result["events"].as_array().unwrap().len() >= 4 {
                break result;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let topics: Vec<_> = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["topic"].as_str().unwrap())
        .collect();
    assert_eq!(
        topics,
        [
            "profile.created",
            "settings.changed",
            "profile.activated",
            "profile.deleted"
        ]
    );
    rig.stop().await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One secret across every profile read path and scope.
async fn secret_settings_are_write_only() {
    const KEY: &str = "owmSecret4711";
    const NEXT: &str = "wuSecret0815";
    let rig = Rig::new().await;
    let mut bus = rig.core.bus().subscribe();
    let id = rig.core.profiles().active().id;
    let settings = format!("/profiles/{id}/settings");
    let merge = [("content-type", "application/merge-patch+json")];
    let set = rig
        .request(
            Method::PATCH,
            &settings,
            Some(json!({"webWeather": {"openWeatherMapApiKey": KEY}})),
            &merge,
        )
        .await;
    let set = json_body(set, StatusCode::OK).await;
    assert_eq!(
        set["webWeather"]["openWeatherMapApiKey"],
        json!({"set": true})
    );
    assert_eq!(
        set["webWeather"]["weatherCompanyApiKey"],
        json!({"set": false})
    );
    assert!(!set.to_string().contains(KEY));

    // Every scope reads the status only.
    let mut bearers = Vec::new();
    for (name, scope) in [
        ("reader", Scope::Read),
        ("controller", Scope::Control),
        ("administrator", Scope::Admin),
    ] {
        let token = rig.core.tokens().create(name, scope, None).unwrap();
        bearers.push(format!("Bearer {token}"));
    }
    for bearer in &bearers {
        for path in [
            settings.clone(),
            format!("/profiles/{id}"),
            "/profiles/active".to_owned(),
            "/profiles".to_owned(),
        ] {
            let response = rig
                .request(Method::GET, &path, None, &[("authorization", bearer)])
                .await;
            let body = json_body(response, StatusCode::OK).await;
            assert!(!body.to_string().contains(KEY), "{path}: {body}");
        }
    }
    let created = rig
        .request(
            Method::POST,
            "/profiles",
            Some(json!({"name": "Copy", "cloneFrom": id})),
            &[],
        )
        .await;
    let created = json_body(created, StatusCode::CREATED).await;
    assert!(!created.to_string().contains(KEY));
    assert_eq!(
        created["settings"]["webWeather"]["openWeatherMapApiKey"]["set"],
        true
    );

    // Sending the read document back keeps the key; a string replaces, null clears.
    let read = json_body(rig.get(&settings).await, StatusCode::OK).await;
    let kept = rig
        .request(Method::PATCH, &settings, Some(read), &merge)
        .await;
    assert_eq!(kept.status(), StatusCode::OK);
    let stored = || {
        rig.core
            .profiles()
            .active()
            .settings
            .web_weather
            .clone()
            .unwrap()
    };
    assert_eq!(stored().open_weather_map_api_key, KEY);
    let replaced = rig
        .request(
            Method::PATCH,
            &settings,
            Some(json!({"webWeather": {
                "openWeatherMapApiKey": {"set": true},
                "weatherUndergroundApiKey": NEXT
            }})),
            &merge,
        )
        .await;
    assert!(
        !json_body(replaced, StatusCode::OK)
            .await
            .to_string()
            .contains(NEXT)
    );
    assert_eq!(stored().open_weather_map_api_key, KEY);
    assert_eq!(stored().weather_underground_api_key, NEXT);
    let cleared = rig
        .request(
            Method::PATCH,
            &settings,
            Some(json!({"webWeather": {"openWeatherMapApiKey": null}})),
            &merge,
        )
        .await;
    assert_eq!(
        json_body(cleared, StatusCode::OK).await["webWeather"]["openWeatherMapApiKey"],
        json!({"set": false})
    );
    assert_eq!(stored().open_weather_map_api_key, "");
    assert_eq!(stored().weather_underground_api_key, NEXT);

    // The change events name the pointers, never the values.
    let mut pointers = Vec::new();
    while let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(200), bus.recv()).await {
        if let Event::Profile(ProfileEvent::SettingsChanged {
            pointers: changed, ..
        }) = event.event
        {
            pointers.extend(changed);
        }
    }
    assert!(
        pointers
            .iter()
            .any(|p| p == "/webWeather/openWeatherMapApiKey"),
        "{pointers:?}"
    );
    let events = json_body(
        rig.get("/events?after=0&topics=settings.changed").await,
        StatusCode::OK,
    )
    .await
    .to_string();
    assert!(events.contains("/webWeather"), "{events}");
    assert!(!events.contains(KEY) && !events.contains(NEXT), "{events}");

    // The schema marks the secret.
    let schema = json_body(rig.get("/settings/schema").await, StatusCode::OK).await;
    let field = &schema["$defs"]["WebWeatherSettings"]["properties"]["openWeatherMapApiKey"];
    assert_eq!(field["x-ferrosky-secret"], true, "{field}");
    assert_eq!(field["oneOf"][0]["writeOnly"], true, "{field}");
    rig.stop().await;
}

async fn web_request(
    app: &Router,
    method: Method,
    path: &str,
    accept: &str,
    peer: [u8; 4],
) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::ACCEPT, accept)
                .extension(ConnectInfo(std::net::SocketAddr::from((peer, 4242))))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn static_client_is_opt_in_and_does_not_replace_api_errors() {
    let public = [192, 168, 0, 9];
    let app = Rig::new().await;
    assert_eq!(
        web_request(&app.app, Method::GET, "/", "text/html", [127, 0, 0, 1])
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("www");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "shell").unwrap();
    std::fs::write(dir.join("main file.js"), "bundle").unwrap();
    std::fs::write(dir.join(".env"), "private").unwrap();
    std::fs::write(temp.path().join("outside"), "private").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(temp.path().join("outside"), dir.join("link.txt")).unwrap();
    let mut cfg = DaemonConfig::default();
    cfg.api.static_dir = Some(dir);
    cfg.security.allow_from = vec!["192.168.0.0/24".parse().unwrap()];
    cfg.security.read_only = true;
    let rig = Rig::with_config(cfg).await;
    for path in ["/", "/index.html", "/session/42?tab=run", "/session/42/"] {
        let r = web_request(&rig.app, Method::GET, path, "text/html", public).await;
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        assert_eq!(r.into_body().collect().await.unwrap().to_bytes(), "shell");
    }
    let head = web_request(&rig.app, Method::HEAD, "/main%20file.js", "*/*", public).await;
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(
        head.headers()[header::CONTENT_TYPE],
        "text/javascript; charset=utf-8"
    );
    assert_eq!(head.headers()[header::CONTENT_LENGTH], "6");
    assert!(
        head.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .is_empty()
    );
    for path in [
        "/missing.js",
        "/.env",
        "/%2e%2e/outside",
        "/a%5c..%5coutside",
        "/link.txt",
        "/api/v2/future",
    ] {
        assert_eq!(
            web_request(&rig.app, Method::GET, path, "text/html", public)
                .await
                .status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    // `/mcp` is the MCP endpoint, not a client route: it never gets the shell, and a remote
    // caller without a token is refused.
    let mcp = web_request(&rig.app, Method::GET, "/mcp", "text/html", public).await;
    assert_eq!(mcp.status(), StatusCode::UNAUTHORIZED);
    for (method, path, accept, peer, status) in [
        (
            Method::GET,
            "/session/42",
            "application/json",
            public,
            StatusCode::NOT_FOUND,
        ),
        (
            Method::GET,
            "/",
            "text/html",
            [10, 1, 1, 1],
            StatusCode::FORBIDDEN,
        ),
        (
            Method::GET,
            "/api/v1/jobs",
            "text/html",
            public,
            StatusCode::UNAUTHORIZED,
        ),
        (
            Method::GET,
            "/api/v1/missing",
            "text/html",
            [127, 0, 0, 1],
            StatusCode::NOT_FOUND,
        ),
        (
            Method::POST,
            "/",
            "text/html",
            public,
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    ] {
        assert_eq!(
            web_request(&rig.app, method, path, accept, peer)
                .await
                .status(),
            status,
            "{path}"
        );
    }
}

#[tokio::test]
async fn the_web_interface_is_switched_at_run_time() {
    let public = [192, 168, 0, 9];
    let www = tempfile::tempdir().unwrap();
    let mut cfg = DaemonConfig::default();
    cfg.api.static_dir = Some(www.path().to_owned());
    cfg.security.bind = vec![std::net::Ipv4Addr::LOCALHOST.into()];
    let rig = Rig::with_config(cfg).await;
    let put = async |body: Value| {
        rig.request(Method::PUT, "/system/web", Some(body), &[])
            .await
    };
    let page = async || {
        web_request(&rig.app, Method::GET, "/", "text/html", public)
            .await
            .status()
    };

    // Without the client files it can be switched off, but not on.
    let refused = put(json!({"enabled": true})).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    let body = refused.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["reason"], "web-not-installed");

    std::fs::write(www.path().join("index.html"), "shell").unwrap();
    assert_eq!(page().await, StatusCode::OK);
    let off = put(json!({"enabled": false})).await;
    assert_eq!(off.status(), StatusCode::OK);
    // The same answer as a daemon that never had a web client.
    assert_eq!(page().await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        web_request(&rig.app, Method::GET, "/", "text/html", [127, 0, 0, 1])
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let on = put(json!({"enabled": true, "network": true})).await;
    let body = on.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(page().await, StatusCode::OK);
    // No listener runs in this test, so no network address is claimed.
    assert_eq!(
        body,
        json!({"available": true, "enabled": true, "network": true, "networkAlways": false,
            "localUrl": "http://127.0.0.1:7420/", "networkUrls": []})
    );
    // `network` keeps its value when the request leaves it out.
    let kept = put(json!({"enabled": true})).await;
    let kept = kept.into_body().collect().await.unwrap().to_bytes();
    let kept: Value = serde_json::from_slice(&kept).unwrap();
    assert_eq!(kept["network"], true);
}
