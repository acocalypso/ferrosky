// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `/livestack/*` over an in-process router with the simulator core: scopes, sessions per target
//! and filter, 20 dithered frames, rejected frames, the queue under a 10x rate, the memory budget,
//! stop and restart, previews, pixels, composites, masters and the saved FITS.

#[allow(
    dead_code,
    reason = "shared helper; not every test file uses every item"
)]
mod scheduler_support;
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_core::meta::{ImageMetadata, ImageType};
use ferrosky_imageio::{CardValue, FitsWriteOptions, read_fits, write_fits};
use ferrosky_imaging::{ImageRecord, StoredFile};
use ferrosky_livestack::stacker::synthetic::{catalogue, render};
use ferrosky_profile::FileFormat;
use ferrosky_proto::Scope;
use http_body_util::BodyExt;
use scheduler_support::Rig;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;
use uuid::Uuid;

const W: u32 = 640;
const H: u32 = 480;

async fn raw(
    rig: &Rig,
    method: Method,
    path: &str,
    auth: &str,
    body: Option<Value>,
    prefer: Option<&str>,
    extra: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Bytes) {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header(header::AUTHORIZATION, auth)
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_100))));
    if let Some(prefer) = prefer {
        request = request.header("Prefer", prefer);
    }
    for (name, value) in extra {
        request = request.header(*name, *value);
    }
    if body.is_some() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
    let response = ferrosky_api::router(rig.core.clone())
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes)
}

async fn call(rig: &Rig, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (status, _, bytes) = raw(rig, method, path, &rig.admin, body, None, &[]).await;
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

/// Run a job route with `Prefer: wait` and return the finished job.
async fn job(rig: &Rig, method: Method, path: &str, body: Option<Value>) -> Value {
    let (status, _, bytes) = raw(rig, method, path, &rig.admin, body, Some("wait=30"), &[]).await;
    let job: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(status.is_success(), "{status} {job}");
    job
}

/// Write a synthetic frame as a FITS file and announce it as a saved image.
fn register(
    rig: &Rig,
    frame: &RawFrame,
    image_type: ImageType,
    target: &str,
    filter: &str,
) -> Uuid {
    let id = Uuid::now_v7();
    let dir = rig.core.imaging().images_dir().join("synthetic");
    let path = dir.join(format!("{id}.fits"));
    let mut meta = ImageMetadata::default();
    meta.image.id = id;
    meta.image.image_type = image_type;
    meta.image.exposure_s = 30.0;
    let size = write_fits(&path, frame, &meta, &FitsWriteOptions::default()).unwrap();
    let record = ImageRecord {
        id,
        captured_at: jiff::Timestamp::now(),
        image_type,
        exposure: Duration::from_secs(30),
        filter: Some(filter.to_owned()),
        target_name: Some(target.to_owned()),
        camera_name: "synthetic".into(),
        width: frame.width,
        height: frame.height,
        binning: 1,
        gain: None,
        offset: None,
        sensor_temperature_c: None,
        stats: None,
        stars: None,
        saved: true,
        file: Some(StoredFile {
            path,
            relative: format!("synthetic/{id}.fits"),
            format: FileFormat::Fits,
            size_bytes: size,
        }),
        meta: Arc::new(meta),
    };
    rig.core.imaging().register_saved(record).id
}

fn light(stars: &[(f64, f64, f64)], shift: (f64, f64), seed: u64) -> RawFrame {
    render(W, H, stars, shift, 2.0, 1000.0, 15.0, seed)
}

async fn session(rig: &Rig, body: Value) -> Value {
    let (status, created) = call(rig, Method::POST, "/livestack/sessions", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created
}

async fn wait_for_frames(rig: &Rig, id: &str, handled: u64) -> Value {
    let started = Instant::now();
    loop {
        let (_, value) = call(rig, Method::GET, &format!("/livestack/sessions/{id}"), None).await;
        let done = value["frames"].as_u64().unwrap() + value["rejectedFrames"].as_u64().unwrap();
        if done >= handled {
            return value;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "timed out waiting for {handled} frames: {value}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn dither(i: u32) -> (f64, f64) {
    (f64::from(i % 5) * 4.3 - 8.0, f64::from(i % 7) * 3.1 - 9.0)
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines, reason = "one scenario read top to bottom")]
async fn scopes_and_capability() {
    let rig = Rig::new().await;
    let read = rig.token("reader", Scope::Read);
    let control = rig.token("controller", Scope::Control);

    let (status, _, _) = raw(
        &rig,
        Method::GET,
        "/livestack/sessions",
        &read,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = raw(
        &rig,
        Method::POST,
        "/livestack/sessions",
        &read,
        Some(json!({})),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, bytes) = raw(
        &rig,
        Method::POST,
        "/livestack/sessions",
        &control,
        Some(json!({"filter": "L", "binning": 2})),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["state"], "waiting");
    assert_eq!(
        created["memoryBytes"], 0,
        "nothing is allocated before a frame"
    );
    for path in [
        format!("/livestack/sessions/{id}/stop"),
        format!("/livestack/sessions/{id}/start"),
    ] {
        let (status, _, _) = raw(&rig, Method::POST, &path, &read, None, None, &[]).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    let (status, _, _) = raw(
        &rig,
        Method::DELETE,
        &format!("/livestack/sessions/{id}"),
        &read,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = raw(
        &rig,
        Method::DELETE,
        &format!("/livestack/sessions/{id}"),
        &control,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, caps) = call(&rig, Method::GET, "/system/capabilities", None).await;
    assert_eq!(caps["livestackAvailable"], true);

    // Validation and unknown sessions.
    let (status, problem) = call(
        &rig,
        Method::POST,
        "/livestack/sessions",
        Some(json!({"binning": 9})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    assert_eq!(problem["reason"], "livestack-invalid");
    let (status, problem) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{}", Uuid::now_v7()),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "livestack-no-session");
    let (status, problem) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{}/stack", Uuid::now_v7()),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["reason"], "livestack-no-session");
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines, reason = "one scenario read top to bottom")]
async fn twenty_dithered_frames_stack_per_filter_and_the_rest_is_rejected() {
    let rig = Rig::new().await;
    let stars = catalogue(W, H, 90, 31);
    let mut events = rig.core.bus().subscribe();
    let luminance = session(&rig, json!({"target": "M 31", "filter": "L"})).await;
    let ha = session(
        &rig,
        json!({"target": "m 31", "filter": "Ha", "binning": 2}),
    )
    .await;
    let (l_id, ha_id) = (
        luminance["id"].as_str().unwrap().to_owned(),
        ha["id"].as_str().unwrap().to_owned(),
    );

    for i in 0..20 {
        register(
            &rig,
            &light(&stars, dither(i), 100 + u64::from(i)),
            ImageType::Light,
            "M 31",
            "L",
        );
        wait_for_frames(&rig, &l_id, u64::from(i) + 1).await;
    }
    // A foreign filter, a dark and another target never join.
    register(
        &rig,
        &light(&stars, (0.0, 0.0), 7),
        ImageType::Light,
        "M 31",
        "Ha",
    );
    register(
        &rig,
        &light(&stars, (0.0, 0.0), 8),
        ImageType::Dark,
        "M 31",
        "L",
    );
    register(
        &rig,
        &light(&stars, (0.0, 0.0), 9),
        ImageType::Light,
        "M 33",
        "L",
    );
    // A frame without stars is rejected, not stacked.
    register(
        &rig,
        &light(&[], (0.0, 0.0), 10),
        ImageType::Light,
        "M 31",
        "L",
    );

    let l = wait_for_frames(&rig, &l_id, 21).await;
    assert_eq!(l["frames"], 20, "{l}");
    assert_eq!(l["rejectedFrames"], 1, "{l}");
    let reasons = l["rejections"].as_object().unwrap();
    assert_eq!(reasons.values().next().unwrap(), 1, "{l}");
    assert_eq!(l["state"], "running");
    assert_eq!(
        (l["width"].as_u64(), l["height"].as_u64()),
        (Some(640), Some(480))
    );
    assert_eq!(l["channels"], 1);
    assert!(l["memoryBytes"].as_u64().unwrap() > 0);
    let h = wait_for_frames(&rig, &ha_id, 1).await;
    assert_eq!(h["frames"], 1, "binning 2 session with the Ha frame: {h}");
    assert_eq!(
        (h["width"].as_u64(), h["height"].as_u64()),
        (Some(320), Some(240))
    );

    let (status, stack) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{l_id}/stack"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{stack}");
    assert_eq!(stack["frames"], 20);
    assert!(stack["median"].as_f64().unwrap() > 900.0);

    // The bus carried one frame event per outcome.
    let mut reference = 0;
    let mut accepted = 0;
    let mut starless = 0;
    while let Ok(event) = events.try_recv() {
        if let ferrosky_app::Event::Livestack(event) = event.event
            && let ferrosky_app::livestack::LivestackEvent::Frame(frame) = event.as_ref()
            && frame.session_id.map(|s| s.to_string()).as_deref() == Some(l_id.as_str())
        {
            match frame.outcome {
                ferrosky_proto::LivestackFrameOutcome::Reference => reference += 1,
                ferrosky_proto::LivestackFrameOutcome::Accepted => accepted += 1,
                ferrosky_proto::LivestackFrameOutcome::Rejected => {
                    assert_eq!(frame.reason.as_deref(), Some("too-few-stars"));
                    starless += 1;
                }
                ferrosky_proto::LivestackFrameOutcome::Dropped => {}
            }
        }
    }
    assert_eq!((reference, accepted, starless), (1, 19, 1));

    // Preview, pixels and the stack summary.
    let (status, headers, jpeg) = raw(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{l_id}/stack/preview?width=320"),
        &rig.admin,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&jpeg[..2], [0xFF, 0xD8]);
    let etag = headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let (status, _, _) = raw(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{l_id}/stack/preview?width=320"),
        &rig.admin,
        None,
        None,
        &[("If-None-Match", &etag)],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    let (status, headers, png) = raw(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{l_id}/stack/preview?format=png&stretch=none"),
        &rig.admin,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(&png[..4], b"\x89PNG");
    let (status, problem) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{l_id}/stack/preview?format=gif"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    let (status, headers, pixels) = raw(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{l_id}/stack/pixels"),
        &rig.admin,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pixels.len(), 640 * 480 * 2);
    assert_eq!(headers["x-width"], "640");
    assert_eq!(headers["x-channels"], "1");
    assert_eq!(headers["x-frames"], "20");

    // The list reports the budget and both sessions.
    let (_, list) = call(&rig, Method::GET, "/livestack/sessions", None).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    assert_eq!(list["memoryBudgetBytes"], 512 * 1024 * 1024);
    assert!(list["memoryUsedBytes"].as_u64().unwrap() > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_frees_memory_and_a_stopped_session_can_start_again() {
    let rig = Rig::new().await;
    let stars = catalogue(W, H, 80, 5);
    let created = session(&rig, json!({})).await;
    let id = created["id"].as_str().unwrap().to_owned();
    for i in 0..3 {
        register(
            &rig,
            &light(&stars, dither(i), 50 + u64::from(i)),
            ImageType::Light,
            "T",
            "L",
        );
    }
    wait_for_frames(&rig, &id, 3).await;
    let (_, list) = call(&rig, Method::GET, "/livestack/sessions", None).await;
    assert!(list["memoryUsedBytes"].as_u64().unwrap() > 0);
    assert!(rig.core.livestack().reserved_bytes() > 0);

    let (status, stopped) = call(
        &rig,
        Method::POST,
        &format!("/livestack/sessions/{id}/stop"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(stopped["memoryBytes"], 0);
    assert_eq!(stopped["frames"], 3, "the final count stays");
    assert_eq!(rig.core.livestack().reserved_bytes(), 0);
    let (_, list) = call(&rig, Method::GET, "/livestack/sessions", None).await;
    assert_eq!(list["memoryUsedBytes"], 0);
    let (status, problem) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{id}/stack"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["reason"], "livestack-no-session");

    // A stopped session ignores new frames.
    register(
        &rig,
        &light(&stars, (1.0, 1.0), 90),
        ImageType::Light,
        "T",
        "L",
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, again) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{id}"),
        None,
    )
    .await;
    assert_eq!(again["frames"], 3);

    let (status, running) = call(
        &rig,
        Method::POST,
        &format!("/livestack/sessions/{id}/start"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{running}");
    assert_eq!(running["frames"], 0);
    let (status, problem) = call(
        &rig,
        Method::POST,
        &format!("/livestack/sessions/{id}/start"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["reason"], "livestack-session-state");
    register(
        &rig,
        &light(&stars, (0.0, 0.0), 91),
        ImageType::Light,
        "T",
        "L",
    );
    let fresh = wait_for_frames(&rig, &id, 1).await;
    assert_eq!(fresh["frames"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_of_two_drops_the_oldest_frame_at_ten_times_the_rate() {
    let rig = Rig::new().await;
    let stars = catalogue(W, H, 120, 12);
    let created = session(&rig, json!({"kappaSigma": null})).await;
    let id = created["id"].as_str().unwrap().to_owned();
    // Pre-render, then announce all frames back to back: far faster than they can be stacked.
    let frames: Vec<RawFrame> = (0..30)
        .map(|i| light(&stars, dither(i), 200 + u64::from(i)))
        .collect();
    for frame in &frames {
        register(&rig, frame, ImageType::Light, "T", "L");
    }
    let started = Instant::now();
    loop {
        let (_, value) = call(
            &rig,
            Method::GET,
            &format!("/livestack/sessions/{id}"),
            None,
        )
        .await;
        let handled = value["frames"].as_u64().unwrap() + value["rejectedFrames"].as_u64().unwrap();
        let (_, list) = call(&rig, Method::GET, "/livestack/sessions", None).await;
        let dropped = list["droppedFrames"].as_u64().unwrap();
        if handled + dropped >= 30 && rig.core.livestack().idle() {
            assert!(dropped > 0, "nothing was dropped: handled {handled}");
            assert!(handled >= 1, "the stacker handled nothing");
            assert_eq!(
                handled + dropped,
                30,
                "every frame is stacked, rejected or dropped"
            );
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(90),
            "{value} {list}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_memory_budget_refuses_a_session_and_fails_a_late_one() {
    let rig = Rig::with_config(|config| config.livestack.memory_budget_mib = 4).await;
    let stars = catalogue(W, H, 80, 3);
    // No image is known yet: the check waits for the first frame.
    let created = session(&rig, json!({"binning": 1})).await;
    let id = created["id"].as_str().unwrap().to_owned();
    register(
        &rig,
        &light(&stars, (0.0, 0.0), 1),
        ImageType::Light,
        "T",
        "L",
    );
    let failed = wait_for_frames(&rig, &id, 1).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert_eq!(failed["reason"], "livestack-memory-budget");
    assert_eq!(failed["memoryBytes"], 0);

    // Now a frame size is known: the next session is refused at once.
    let (status, problem) = call(
        &rig,
        Method::POST,
        "/livestack/sessions",
        Some(json!({"binning": 1})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["reason"], "livestack-memory-budget");
    assert!(problem["reasonArgs"]["budget"].is_string(), "{problem}");
    // A binning of 4 fits (640x480 -> 160x120).
    let small = session(&rig, json!({"binning": 4})).await;
    assert_eq!(small["state"], "waiting");
    assert!(rig.core.livestack().reserved_bytes() > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn saving_writes_fits_with_ncombine_and_registers_the_image() {
    let rig = Rig::new().await;
    let stars = catalogue(W, H, 90, 41);
    let created = session(
        &rig,
        json!({"target": "NGC 7000", "filter": "Ha", "combine": "kappaSigma"}),
    )
    .await;
    let id = created["id"].as_str().unwrap().to_owned();
    for i in 0..6 {
        register(
            &rig,
            &light(&stars, dither(i), 300 + u64::from(i)),
            ImageType::Light,
            "NGC 7000",
            "Ha",
        );
        // One frame at a time: the queue of two drops the oldest frame on a slow host.
        wait_for_frames(&rig, &id, u64::from(i) + 1).await;
    }

    let (status, _) = call(
        &rig,
        Method::POST,
        &format!("/livestack/sessions/{}/stack/save", Uuid::now_v7()),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let finished = job(
        &rig,
        Method::POST,
        &format!("/livestack/sessions/{id}/stack/save"),
        Some(json!({"name": "ngc/7000 stack"})),
    )
    .await;
    assert_eq!(finished["state"], "succeeded", "{finished}");
    assert_eq!(finished["kind"], "livestack.save");
    assert_eq!(finished["result"]["frames"], 6);
    let image: Uuid = finished["result"]["imageIds"][0]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let record = rig
        .core
        .imaging()
        .catalog()
        .get(image)
        .expect("registered image");
    assert!(record.saved);
    assert_eq!(record.filter.as_deref(), Some("Ha"));
    let file = record.file.clone().unwrap();
    assert!(
        file.relative.starts_with("livestack/ngc_7000 stack"),
        "{}",
        file.relative
    );
    let (frame, cards) = read_fits(&file.path, &FramePool::new(1)).unwrap();
    assert_eq!((frame.width, frame.height), (W, H));
    let card = |key: &str| cards.iter().find(|c| c.key == key).map(|c| c.value.clone());
    assert_eq!(card("NCOMBINE"), Some(CardValue::Int(6)));
    assert_eq!(card("STACKCNT"), Some(CardValue::Int(6)));
    assert_eq!(card("STACKMOD"), Some(CardValue::Str("kappa-sigma".into())));
    let (status, found) = call(&rig, Method::GET, &format!("/images/{image}"), None).await;
    assert_eq!(status, StatusCode::OK, "{found}");

    // The saved stack never feeds back into a session.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, after) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{id}"),
        None,
    )
    .await;
    assert_eq!(after["frames"], 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn composite_is_a_png_of_mono_stacks() {
    let rig = Rig::new().await;
    let stars = catalogue(W, H, 90, 77);
    let red = session(&rig, json!({"filter": "R", "binning": 2})).await;
    let blue = session(&rig, json!({"filter": "B", "binning": 2})).await;
    let (red_id, blue_id) = (
        red["id"].as_str().unwrap().to_owned(),
        blue["id"].as_str().unwrap().to_owned(),
    );
    for i in 0..3 {
        register(
            &rig,
            &light(&stars, dither(i), 400 + u64::from(i)),
            ImageType::Light,
            "T",
            "R",
        );
        register(
            &rig,
            &light(&stars, dither(i + 1), 500 + u64::from(i)),
            ImageType::Light,
            "T",
            "B",
        );
        // The queue holds two frames and drops the oldest, so the next pair waits.
        wait_for_frames(&rig, &red_id, u64::from(i) + 1).await;
        wait_for_frames(&rig, &blue_id, u64::from(i) + 1).await;
    }
    let (status, headers, png) = raw(
        &rig,
        Method::GET,
        &format!("/livestack/composite?red={red_id}&blue={blue_id}&width=200"),
        &rig.admin,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&png));
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(&png[..4], b"\x89PNG");
    let decoded = image::load_from_memory(&png).unwrap();
    assert_eq!(decoded.width(), 200);
    assert!(matches!(decoded, image::DynamicImage::ImageRgb8(_)));

    let (status, problem) = call(&rig, Method::GET, "/livestack/composite", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    let (status, problem) = call(
        &rig,
        Method::GET,
        &format!("/livestack/composite?green={}", Uuid::now_v7()),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{problem}");
}

#[tokio::test(flavor = "multi_thread")]
async fn masters_are_built_from_saved_images_and_calibrate_the_stack() {
    let rig = Rig::new().await;
    let stars = catalogue(W, H, 90, 19);
    let created = session(&rig, json!({"binning": 2})).await;
    let id = created["id"].as_str().unwrap().to_owned();
    let darks: Vec<Uuid> = (0..3)
        .map(|i| {
            register(
                &rig,
                &render(W, H, &[], (0.0, 0.0), 2.0, 200.0, 3.0, 600 + i),
                ImageType::Dark,
                "T",
                "L",
            )
        })
        .collect();
    let finished = job(
        &rig,
        Method::PUT,
        &format!("/livestack/sessions/{id}/masters/dark"),
        Some(json!({"imageIds": darks})),
    )
    .await;
    assert_eq!(finished["state"], "succeeded", "{finished}");
    assert_eq!(finished["result"]["frames"], 3);
    let (_, masters) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{id}/masters"),
        None,
    )
    .await;
    assert_eq!(masters["items"], json!([{"kind": "dark", "frames": 3}]));

    // Lights over a sky of 1000 ADU: the dark takes 200 away.
    for i in 0..3 {
        register(
            &rig,
            &light(&stars, dither(i), 700 + u64::from(i)),
            ImageType::Light,
            "T",
            "L",
        );
    }
    let running = wait_for_frames(&rig, &id, 3).await;
    assert_eq!(
        running["masters"],
        json!({"bias": false, "dark": true, "flat": false})
    );
    let (_, stack) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{id}/stack"),
        None,
    )
    .await;
    let median = stack["median"].as_f64().unwrap();
    assert!((700.0..900.0).contains(&median), "median {median}");

    let (status, problem) = call(
        &rig,
        Method::PUT,
        &format!("/livestack/sessions/{id}/masters/flat"),
        Some(json!({"imageIds": []})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    let missing = job(
        &rig,
        Method::PUT,
        &format!("/livestack/sessions/{id}/masters/bias"),
        Some(json!({"imageIds": [Uuid::now_v7()]})),
    )
    .await;
    assert_eq!(missing["state"], "failed");
    assert_eq!(missing["error"]["reason"], "livestack-image-not-found");

    let (status, _) = call(
        &rig,
        Method::DELETE,
        &format!("/livestack/sessions/{id}/masters/dark"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, masters) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{id}/masters"),
        None,
    )
    .await;
    assert_eq!(masters["items"], json!([]));
}

/// Real simulator frames: the mount is nudged by a few arcseconds between exposures (a dither)
/// and every saved frame joins the session of its target.
#[tokio::test(flavor = "multi_thread")]
async fn twenty_dithered_simulator_frames_stack() {
    let rig = Rig::with_config(|config| {
        config.sim =
            Some(json!({"camera": {"width": 1024, "height": 768, "focalLengthMm": 150.0}}));
    })
    .await;
    for kind in [
        ferrosky_core::kind::DeviceKind::Camera,
        ferrosky_core::kind::DeviceKind::Mount,
    ] {
        let job = rig.core.connect_job(kind, None).unwrap();
        rig.core
            .jobs()
            .wait(job.id, Duration::from_secs(10))
            .await
            .unwrap();
    }
    let (_, mount) = call(&rig, Method::GET, "/devices/mount", None).await;
    let start = &mount["status"]["coordinates"];
    let (ra, dec) = (
        start["raDeg"].as_f64().unwrap(),
        start["decDeg"].as_f64().unwrap(),
    );
    let mine = session(&rig, json!({"target": "SimField", "binning": 1})).await;
    let other = session(&rig, json!({"target": "Elsewhere"})).await;
    let id = mine["id"].as_str().unwrap().to_owned();
    let token = ferrosky_core::CancellationToken::new();
    for i in 0..20u32 {
        let (status, slew) = call(
            &rig,
            Method::POST,
            "/devices/mount/slew",
            Some(json!({"target": {
                "raDeg": ra + f64::from(i % 4) * 0.004,
                "decDeg": dec + f64::from(i % 5) * 0.004,
            }})),
        )
        .await;
        assert!(status.is_success(), "{slew}");
        let slew: Uuid = slew["id"].as_str().unwrap().parse().unwrap();
        rig.core
            .jobs()
            .wait(slew, Duration::from_secs(20))
            .await
            .unwrap();
        let mut request =
            ferrosky_imaging::CaptureRequest::new(Duration::from_millis(500), ImageType::Light);
        request.target_name = Some("SimField".into());
        rig.core.imaging().capture(request, &token).await.unwrap();
        rig.core.imaging().flush().await;
        wait_for_frames(&rig, &id, u64::from(i) + 1).await;
    }
    let done = wait_for_frames(&rig, &id, 20).await;
    assert_eq!(done["frames"], 20, "{done}");
    assert_eq!(done["rejectedFrames"], 0, "{done}");
    let (_, idle) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{}", other["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(idle["frames"], 0);
    let (_, stack) = call(
        &rig,
        Method::GET,
        &format!("/livestack/sessions/{id}/stack"),
        None,
    )
    .await;
    assert_eq!(stack["frames"], 20);
}
