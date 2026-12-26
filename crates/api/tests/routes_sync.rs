// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `/site/gnss`, `/site/sync` and `/system/time/sync` over an in-process router with the
//! simulator, a fake gpsd on loopback and a manual clock. The host clock is never touched: the
//! tests use the daemon offset, or `mode: host` on a daemon that does not allow it.

#[allow(
    dead_code,
    reason = "shared helper; not every test file uses every item"
)]
mod scheduler_support;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::Scope;
use http_body_util::BodyExt;
use scheduler_support::Rig;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tower::ServiceExt;

/// A gpsd that sends SKY and TPV reports until told to stop; stopping closes the connection and
/// the listener, like a gpsd that was shut down.
struct FakeGpsd {
    port: u16,
    stop: mpsc::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeGpsd {
    fn start(time: &str, bind: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", bind)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stop, stopped) = mpsc::channel::<()>();
        let tpv = format!(
            "{{\"class\":\"TPV\",\"mode\":3,\"time\":\"{time}\",\"lat\":48.1173,\"lon\":11.5167,\"altMSL\":545.4}}\n"
        );
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut command = String::new();
            let _ = reader.read_line(&mut command);
            let sky = "{\"class\":\"SKY\",\"hdop\":0.8,\"uSat\":9}\n";
            while stopped.try_recv().is_err() {
                if stream.write_all(sky.as_bytes()).is_err()
                    || stream.write_all(tpv.as_bytes()).is_err()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        Self {
            port,
            stop,
            thread: Some(thread),
        }
    }

    fn shut_down(mut self) -> u16 {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
        self.port
    }
}

fn configure_gpsd(rig: &Rig, port: u16) {
    let id = rig.core.profiles().active().id;
    rig.core
        .profiles()
        .update_settings(id, |settings| {
            settings.gnss.source = ferrosky_profile::settings::GnssSourceKind::Gpsd;
            settings.gnss.gpsd_host = "127.0.0.1".into();
            settings.gnss.gpsd_port = port;
        })
        .unwrap();
}

async fn gnss_state(rig: &Rig) -> Value {
    let (status, state) = rig.call(Method::GET, "/site/gnss", None).await;
    assert_eq!(status, StatusCode::OK);
    state
}

async fn wait_for_state(rig: &Rig, wanted: &str, within: Duration) -> Value {
    let start = Instant::now();
    loop {
        let state = gnss_state(rig).await;
        if state["state"] == wanted {
            return state;
        }
        assert!(
            start.elapsed() < within,
            "state {wanted} not reached within {within:?}: {state}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn finish(rig: &Rig, job: &Value) -> Value {
    let id = job["id"].as_str().unwrap().to_owned();
    for _ in 0..400 {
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

async fn site(rig: &Rig) -> (Value, String) {
    let (status, headers, body) = rig.full(Method::GET, "/site", &rig.admin, None, None).await;
    assert_eq!(status, StatusCode::OK);
    (
        body,
        headers[header::ETAG]
            .to_str()
            .unwrap()
            .trim_matches('"')
            .to_owned(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn scopes_are_enforced_and_gnss_is_off_by_default() {
    let rig = Rig::new().await;
    let read = rig.token("r", Scope::Read);
    let control = rig.token("c", Scope::Control);
    for token in [&read, &control] {
        for (path, body) in [
            (
                "/site/sync",
                json!({"source": "device", "latitudeDeg": 48.2, "longitudeDeg": 11.6}),
            ),
            ("/system/time/sync", json!({"source": "gnss"})),
        ] {
            let (status, _, _) = rig.full(Method::POST, path, token, None, Some(body)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        }
    }
    let (status, _, state) = rig.full(Method::GET, "/site/gnss", &read, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["state"], "off");
    assert!(state.get("fix").is_none());
    let (_, caps) = rig.call(Method::GET, "/system/capabilities", None).await;
    let sources = caps["gnssSources"].as_array().unwrap();
    assert!(sources.contains(&json!("gpsd")), "{caps}");
}

#[tokio::test(flavor = "multi_thread")]
async fn gpsd_fake_reaches_fix_then_errors_when_stopped_and_recovers() {
    let rig = Rig::new().await;
    let mut events = rig.core.bus().subscribe();
    let fake = FakeGpsd::start("2027-03-20T22:10:00.000Z", 0);
    let port = fake.port;
    let started = Instant::now();
    configure_gpsd(&rig, port);
    let state = wait_for_state(&rig, "fix", Duration::from_secs(2)).await;
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(state["source"], "gpsd");
    assert_eq!(state["fix"]["latitudeDeg"], 48.1173);
    assert_eq!(state["fix"]["elevationM"], 545.4);
    assert_eq!(state["fix"]["satellites"], 9);
    assert!(state["fixAgeS"].as_f64().unwrap() < 5.0);

    fake.shut_down();
    let state = wait_for_state(&rig, "error", Duration::from_secs(10)).await;
    assert!(
        matches!(
            state["reason"].as_str(),
            Some("gnss-link-lost" | "gnss-connect-failed")
        ),
        "{state}"
    );
    assert!(state["detail"].is_string());
    assert!(state["fix"].is_object(), "the stale fix stays for its age");

    // The daemon keeps retrying: a restarted gpsd on the same port is picked up again.
    let _again = FakeGpsd::start("2027-03-20T22:10:00.000Z", port);
    wait_for_state(&rig, "fix", Duration::from_secs(20)).await;

    // The bus carried the transitions fix -> error -> fix.
    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let ferrosky_app::Event::Gnss(dto) = event.event {
            seen.push(format!("{:?}", dto.state));
        }
    }
    assert!(seen.iter().any(|s| s == "Error"), "{seen:?}");
    assert_eq!(seen.last().map(String::as_str), Some("Fix"), "{seen:?}");

    // Clearing the source stops the service.
    let id = rig.core.profiles().active().id;
    rig.core
        .profiles()
        .update_settings(id, |s| {
            s.gnss.source = ferrosky_profile::settings::GnssSourceKind::None;
        })
        .unwrap();
    wait_for_state(&rig, "off", Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn device_sync_updates_the_site_and_its_etag() {
    let rig = Rig::new().await;
    let (before, etag_before) = site(&rig).await;
    // About 8 km from the default site: no confirmation needed.
    let (status, job) = rig
        .call(
            Method::POST,
            "/site/sync",
            Some(json!({"source": "device", "latitudeDeg": 48.2, "longitudeDeg": 11.6})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "site.sync");
    let done = finish(&rig, &job).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let result = &done["result"];
    assert_eq!(result["source"], "device");
    assert_eq!(result["changed"], true);
    assert!(result["distanceKm"].as_f64().unwrap() < 10.0);

    let (after, etag_after) = site(&rig).await;
    assert_eq!(after["latitudeDeg"], 48.2);
    assert_eq!(after["longitudeDeg"], 11.6);
    assert_eq!(after["elevationM"], before["elevationM"], "elevation kept");
    assert_eq!(after["name"], before["name"]);
    assert_ne!(etag_before, etag_after);
    assert_eq!(
        result["etag"].as_str().unwrap().trim_matches('"'),
        etag_after
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_far_move_needs_confirmation() {
    let rig = Rig::new().await;
    let (_, etag) = site(&rig).await;
    let berlin = json!({"source": "device", "latitudeDeg": 52.52, "longitudeDeg": 13.405, "elevationM": 34.0});
    let (status, problem) = rig
        .call(Method::POST, "/site/sync", Some(berlin.clone()))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["reason"], "site-far-move-unconfirmed");
    let distance = problem["distanceKm"].as_f64().unwrap();
    assert!((distance - 504.0).abs() < 5.0, "{distance}");
    assert_eq!(problem["confirmDistanceKm"], 10.0);
    assert_eq!(site(&rig).await.1, etag, "the site did not change");

    let mut confirmed = berlin;
    confirmed["confirm"] = json!(true);
    let (status, job) = rig.call(Method::POST, "/site/sync", Some(confirmed)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = finish(&rig, &job).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let (after, new_etag) = site(&rig).await;
    assert_eq!(after["latitudeDeg"], 52.52);
    assert_eq!(after["elevationM"], 34.0);
    assert_ne!(new_etag, etag);
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_device_positions_are_rejected() {
    let rig = Rig::new().await;
    let (status, problem) = rig
        .call(
            Method::POST,
            "/site/sync",
            Some(json!({"source": "device"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    let (status, _) = rig
        .call(
            Method::POST,
            "/site/sync",
            Some(json!({"source": "device", "latitudeDeg": 123.0, "longitudeDeg": 1.0})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = rig
        .call(
            Method::POST,
            "/site/sync",
            Some(json!({"source": "gnss", "timeoutS": 0})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test(flavor = "multi_thread")]
async fn gnss_site_sync_uses_the_fix_and_reports_a_missing_one() {
    let rig = Rig::new().await;
    // No receiver configured.
    let (status, problem) = rig
        .call(Method::POST, "/site/sync", Some(json!({"source": "gnss"})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["reason"], "gnss-not-configured");

    // A configured receiver that never answers: the job fails with gnss-no-fix.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = closed.local_addr().unwrap().port();
    drop(closed);
    configure_gpsd(&rig, closed_port);
    let (status, job) = rig
        .call(
            Method::POST,
            "/site/sync",
            Some(json!({"source": "gnss", "timeoutS": 0.5})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = finish(&rig, &job).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"]["reason"], "gnss-no-fix", "{done}");

    // With a fix the job waits for it and writes the site.
    let fake = FakeGpsd::start("2027-03-20T22:10:00.000Z", 0);
    configure_gpsd(&rig, fake.port);
    let (status, job) = rig
        .call(
            Method::POST,
            "/site/sync",
            Some(json!({"source": "gnss", "timeoutS": 10})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = finish(&rig, &job).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["result"]["fix"]["satellites"], 9);
    let (after, _) = site(&rig).await;
    assert_eq!(after["latitudeDeg"], 48.1173);
    assert_eq!(after["longitudeDeg"], 11.5167);
    assert_eq!(after["elevationM"], 545.4);
    fake.shut_down();
}

#[tokio::test(flavor = "multi_thread")]
async fn time_and_site_reach_the_mount_or_say_why_not() {
    let rig = Rig::new().await;
    let path = "/devices/mount/time-and-site";
    let both = json!({"time": true, "site": true});
    let (status, problem) = rig.call(Method::POST, path, Some(both.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    // Without a mount there is nothing to take over.
    let (status, problem) = rig
        .call(
            Method::POST,
            "/system/time/sync",
            Some(json!({"source": "mount"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["reason"], "mount-no-time", "{problem}");

    let job = rig.core.connect_job(DeviceKind::Mount, None).unwrap();
    rig.core
        .jobs()
        .wait(job.id, Duration::from_secs(5))
        .await
        .unwrap();
    let read = rig.token("r", Scope::Read);
    let (status, _, _) = rig
        .full(Method::POST, path, &read, None, Some(both.clone()))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // The simulated mount follows the clock and the site of the daemon by itself.
    let (status, result) = rig.call(Method::POST, path, Some(both)).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"time": "unsupported", "site": "unsupported"})
    );
    let (_, result) = rig
        .call(
            Method::POST,
            path,
            Some(json!({"time": false, "site": false})),
        )
        .await;
    assert_eq!(result, json!({"time": "skipped", "site": "skipped"}));
}

#[tokio::test(flavor = "multi_thread")]
async fn client_time_shows_in_system_time_and_in_new_fits_headers() {
    let rig = Rig::new().await;
    let (_, before) = rig.call(Method::GET, "/system/time", None).await;
    assert_eq!(before["clockSource"], "system");
    assert_eq!(before["offsetS"], 0.0);
    assert_eq!(before["canSetHostClock"], false);
    assert!(before.get("lastSyncAt").is_none());

    // A client whose clock is 120 s ahead; `auto` falls back to the offset here.
    let ahead = rig.core.clock().now() + jiff::SignedDuration::from_secs(120);
    let (status, result) = rig
        .call(
            Method::POST,
            "/system/time/sync",
            Some(json!({"source": "client", "utc": ahead.to_string()})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["applied"], "offset");
    assert_eq!(result["fallbackReason"], "clock-set-not-permitted");
    assert!((result["deltaS"].as_f64().unwrap() - 120.0).abs() < 0.5);

    let (_, after) = rig.call(Method::GET, "/system/time", None).await;
    assert_eq!(after["clockSource"], "offset");
    assert!(
        (after["offsetS"].as_f64().unwrap() - 120.0).abs() < 0.5,
        "{after}"
    );
    assert_eq!(after["lastSyncSource"], "client");
    assert!(after["lastSyncAt"].is_string());
    let utc: jiff::Timestamp = after["utc"].as_str().unwrap().parse().unwrap();
    assert!((utc.as_second() - ahead.as_second()).abs() <= 1);

    // A new frame carries the adjusted time in DATE-OBS.
    let job = rig.core.connect_job(DeviceKind::Camera, None).unwrap();
    rig.core
        .jobs()
        .wait(job.id, Duration::from_secs(5))
        .await
        .unwrap();
    let app = ferrosky_api::router(rig.core.clone());
    let send = |method: Method, path: &str, body: Option<Value>| {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::AUTHORIZATION, &rig.admin)
            .header("Prefer", "wait=5")
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_001))));
        let body = body.map_or_else(Body::empty, |b| {
            request = std::mem::take(&mut request).header(header::CONTENT_TYPE, "application/json");
            Body::from(b.to_string())
        });
        let app = app.clone();
        let request = request.body(body).unwrap();
        async move { app.oneshot(request).await.unwrap() }
    };
    let response = send(
        Method::POST,
        "/imaging/captures",
        Some(json!({"exposureS": 0.01, "save": false})),
    )
    .await;
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let job: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(job["state"], "succeeded", "{job}");
    let id = job["result"]["imageId"].as_str().unwrap().to_owned();
    let file = send(Method::GET, &format!("/images/{id}/file"), None)
        .await
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let (_, cards) = ferrosky_imageio::read_fits_from(
        std::io::Cursor::new(file),
        &ferrosky_core::frame::FramePool::new(1),
    )
    .unwrap();
    let date_obs = cards
        .iter()
        .find(|c| c.key == "DATE-OBS")
        .map(|c| format!("{:?}", c.value))
        .expect("DATE-OBS");
    // The manual clock reads 2027-03-20T22:00:00 plus a few milliseconds; +120 s.
    assert!(date_obs.contains("2027-03-20T22:02:0"), "{date_obs}");
}

#[tokio::test(flavor = "multi_thread")]
async fn small_offsets_and_bad_requests_change_nothing() {
    let rig = Rig::new().await;
    let near = rig.core.clock().now() + jiff::SignedDuration::from_secs(1);
    let (status, result) = rig
        .call(
            Method::POST,
            "/system/time/sync",
            Some(json!({"source": "client", "utc": near.to_string()})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["applied"], "none");
    let (_, time) = rig.call(Method::GET, "/system/time", None).await;
    assert_eq!(time["clockSource"], "system");
    assert!(time.get("lastSyncAt").is_none());

    let (status, _) = rig
        .call(
            Method::POST,
            "/system/time/sync",
            Some(json!({"source": "client"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = rig
        .call(
            Method::POST,
            "/system/time/sync",
            Some(json!({"source": "client", "utc": "1999-01-01T00:00:00Z"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, problem) = rig
        .call(
            Method::POST,
            "/system/time/sync",
            Some(json!({"source": "gnss"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["reason"], "gnss-not-configured");
}

#[tokio::test(flavor = "multi_thread")]
async fn host_mode_is_refused_where_the_host_clock_cannot_be_set() {
    let rig = Rig::new().await;
    let ahead = rig.core.clock().now() + jiff::SignedDuration::from_secs(300);
    let (status, problem) = rig
        .call(
            Method::POST,
            "/system/time/sync",
            Some(json!({"source": "client", "utc": ahead.to_string(), "mode": "host"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    assert_eq!(problem["reason"], "clock-set-not-permitted");
    let (_, time) = rig.call(Method::GET, "/system/time", None).await;
    assert_eq!(time["clockSource"], "system", "nothing changed");
}

#[tokio::test(flavor = "multi_thread")]
async fn gnss_time_sets_the_offset_from_the_satellite_clock() {
    let rig = Rig::new().await;
    let fake = FakeGpsd::start("2027-03-20T22:10:00.000Z", 0);
    configure_gpsd(&rig, fake.port);
    wait_for_state(&rig, "fix", Duration::from_secs(5)).await;
    let (status, result) = rig
        .call(
            Method::POST,
            "/system/time/sync",
            Some(json!({"source": "gnss", "mode": "offset"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["applied"], "offset");
    // The manual clock reads 22:00:00; the satellites say 22:10:00.
    assert!(
        (result["offsetS"].as_f64().unwrap() - 600.0).abs() < 2.0,
        "{result}"
    );
    let (_, time) = rig.call(Method::GET, "/system/time", None).await;
    assert_eq!(time["lastSyncSource"], "gnss");
    fake.shut_down();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_during_an_exposure_is_busy_unless_forced() {
    let rig = Rig::new().await;
    let job = rig.core.connect_job(DeviceKind::Camera, None).unwrap();
    rig.core
        .jobs()
        .wait(job.id, Duration::from_secs(5))
        .await
        .unwrap();
    let app = ferrosky_api::router(rig.core.clone());
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/imaging/captures")
        .header(header::AUTHORIZATION, &rig.admin)
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49_002))))
        .body(Body::from(
            json!({"exposureS": 3, "save": false}).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let started = Instant::now();
    while !rig.core.imaging().state().borrow().busy {
        assert!(started.elapsed() < Duration::from_secs(5), "never busy");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let ahead = rig.core.clock().now() + jiff::SignedDuration::from_secs(60);
    let body = json!({"source": "client", "utc": ahead.to_string(), "mode": "offset"});
    let (status, problem) = rig
        .call(Method::POST, "/system/time/sync", Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["reason"], "time-sync-busy");
    let mut forced = body;
    forced["force"] = json!(true);
    let (status, result) = rig
        .call(Method::POST, "/system/time/sync", Some(forced))
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["applied"], "offset");
}
