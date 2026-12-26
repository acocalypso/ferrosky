// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Catalogue packs, search, visibility and favourite-target routes.

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use ferrosky_app::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, logging, paths::Roots,
    shutdown::shutdown, tokens::TokenStore,
};
use ferrosky_catalog::{PackManifest, build_pack};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

struct Rig {
    core: CoreHandle,
    app: Router,
    _dir: tempfile::TempDir,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let packs = dir.path().join("packs");
        std::fs::create_dir_all(&packs).unwrap();
        let source = dir.path().join("deep.json");
        std::fs::write(
            &source,
            json!({
                "meta": {"name": "Deep", "license": "CC-BY-SA-4.0", "attribution": "Test"},
                "objects": [
                    {"id": "M31", "name": "Andromeda Galaxy", "aliases": ["NGC 224"], "type": "Galaxy",
                     "raDeg": 10.68, "decDeg": 41.27, "mag": 3.4, "major": 190.0,
                     "properties": {"surfaceBrightness": 22.2}},
                    {"id": "NGC 7000", "name": "North America Nebula", "type": "Nebula",
                     "raDeg": 314.7, "decDeg": 44.3, "mag": 4.0, "major": 120.0}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let manifest = PackManifest {
            id: "deep".into(),
            ..PackManifest::default()
        };
        build_pack(&source, &packs.join("deep.fskpack"), &manifest).unwrap();
        build_pack(
            &source,
            &packs.join("sup.fskpack"),
            &PackManifest {
                id: "sup".into(),
                license: Some("GPL-2.0-or-later".into()),
                ..PackManifest::default()
            },
        )
        .unwrap();
        let paths = Roots::under(dir.path()).paths("catalog-routes");
        paths.ensure_dirs().unwrap();
        let config = DaemonConfig {
            catalog_dir: Some(packs),
            ..DaemonConfig::default()
        };
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).unwrap();
        let opts = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "catalog-routes".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        let core = Core::start(opts).await.unwrap();
        let app = ferrosky_api::router(core.clone());
        Self {
            core,
            app,
            _dir: dir,
        }
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 41_000))));
        let body = match body {
            Some(body) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .app
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

#[tokio::test]
async fn packs_report_licence_attribution_and_distribution_tier() {
    let rig = Rig::new().await;
    let (status, packs) = rig.call(Method::GET, "/catalog/packs", None).await;
    assert_eq!(status, StatusCode::OK);
    let by_id = |id: &str| {
        packs
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()
    };
    assert_eq!(by_id("deep")["license"], "CC-BY-SA-4.0");
    assert_eq!(by_id("deep")["distribution"], "bundled");
    assert_eq!(by_id("sup")["distribution"], "optional");
    assert_eq!(by_id("deep")["attribution"], "Test");
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn search_object_and_visibility() {
    let rig = Rig::new().await;
    let (_, found) = rig
        .call(Method::GET, "/catalog/search?q=ngc224&pack=deep", None)
        .await;
    assert_eq!(found[0]["id"], "M31");
    let (_, query) = rig
        .call(
            Method::GET,
            "/catalog/query?pack=deep&maxMagnitude=3.5",
            None,
        )
        .await;
    assert_eq!(query.as_array().unwrap().len(), 1);
    let (status, visibility) = rig
        .call(
            Method::GET,
            "/catalog/objects/M31/visibility?at=2026-11-23T00:00:00Z",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{visibility}");
    assert_eq!(visibility["curve"].as_array().unwrap().len(), 49);
    assert!(visibility["moonSeparationDeg"].is_number());
    let (status, _) = rig
        .call(Method::GET, "/catalog/objects/nope/visibility", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn any_position_has_a_forecast() {
    let rig = Rig::new().await;
    let at = "at=2026-11-23T00:00:00Z";
    let (_, object) = rig
        .call(
            Method::GET,
            &format!("/catalog/objects/M31/visibility?{at}"),
            None,
        )
        .await;
    let (status, mut point) = rig
        .call(
            Method::GET,
            &format!("/sky/visibility?raDeg=10.68&decDeg=41.27&{at}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{point}");
    assert_eq!(point["id"], "");
    point["id"] = json!("M31");
    assert_eq!(point, object);
    for wrong in ["raDeg=360&decDeg=0", "raDeg=0&decDeg=91"] {
        let (status, _) = rig
            .call(Method::GET, &format!("/sky/visibility?{wrong}"), None)
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");
    }
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn queries_know_the_constellation_and_the_coming_night() {
    let rig = Rig::new().await;
    let names = async |filter: &str| {
        let (status, found) = rig
            .call(
                Method::GET,
                &format!("/catalog/query?pack=deep&{filter}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{found}");
        let found: Vec<_> = found
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().to_owned())
            .collect();
        found
    };
    // The source names no constellation; the position decides.
    assert_eq!(names("constellation=and").await, ["M31"]);
    assert_eq!(names("constellation=Cyg").await, ["NGC 7000"]);
    // NGC 7000 never sets at the example site, and M31 culminates at 83 degrees.
    assert!(
        names("visibleTonight=true&minAltitudeDeg=0")
            .await
            .contains(&"NGC 7000".to_owned())
    );
    assert!(
        !names("visibleTonight=true&minAltitudeDeg=84")
            .await
            .contains(&"M31".to_owned())
    );
    // Walls up to 89 degrees around the site hide both, tonight and now.
    let (_, mut site) = rig.call(Method::GET, "/site", None).await;
    site["horizon"] = json!([{"azimuthDeg": 0.0, "altitudeDeg": 89.0}]);
    let (status, _) = rig.call(Method::PUT, "/site", Some(site)).await;
    assert_eq!(status, StatusCode::OK);
    for filter in ["visibleTonight", "visibleNow"] {
        let seen = names(&format!("{filter}=true&minAltitudeDeg=0")).await;
        assert!(seen.is_empty(), "{filter}: {seen:?}");
    }
    let (status, _) = rig
        .call(Method::GET, "/catalog/query?minAltitudeDeg=91", None)
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn queries_filter_by_surface_brightness() {
    let rig = Rig::new().await;
    let query = async |filter: &str| {
        rig.call(
            Method::GET,
            &format!("/catalog/query?pack=deep&{filter}"),
            None,
        )
        .await
    };
    // The nebula has no value and never matches.
    let (_, found) = query("maxSurfaceBrightness=22.5").await;
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["id"], "M31");
    assert_eq!(found[0]["surfaceBrightness"], 22.2);
    for none in ["maxSurfaceBrightness=22", "minSurfaceBrightness=22.5"] {
        let (status, found) = query(none).await;
        assert_eq!((status, found), (StatusCode::OK, json!([])), "{none}");
    }
    let (_, all) = query("").await;
    assert_eq!(all.as_array().unwrap().len(), 2);
    assert!(all[1].get("surfaceBrightness").is_none());
    for wrong in [
        "minSurfaceBrightness=23&maxSurfaceBrightness=22",
        "maxSurfaceBrightness=NaN",
    ] {
        let (status, _) = query(wrong).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");
    }
    shutdown(&rig.core, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn favourite_targets_crud_and_validation() {
    let rig = Rig::new().await;
    let body = json!({"name": "Andromeda", "raDeg": 10.68, "decDeg": 41.27,
        "rotationDeg": 15.0, "notes": "mosaic", "catalogObjectId": "M31"});
    let (status, created) = rig.call(Method::POST, "/targets", Some(body.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let (_, list) = rig.call(Method::GET, "/targets", None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let mut changed = body;
    changed["name"] = json!("M31 panel 1");
    let (status, updated) = rig
        .call(Method::PUT, &format!("/targets/{id}"), Some(changed))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["name"], "M31 panel 1");
    let (status, _) = rig
        .call(
            Method::POST,
            "/targets",
            Some(json!({"name": " ", "raDeg": 1.0, "decDeg": 1.0})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = rig
        .call(Method::DELETE, &format!("/targets/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = rig.call(Method::GET, &format!("/targets/{id}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    shutdown(&rig.core, Duration::from_secs(5)).await;
}
