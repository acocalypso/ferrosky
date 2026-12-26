// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! PHD2 client against an in-process mock event server that replays realistic PHD2 lines:
//! connect (`Version`, `AppState`), profile selection, loop, `find_star`, guide with
//! calibration and settle, dither with settle, pause, stop, error responses, unknown events and
//! malformed lines, connection loss and reconnect.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_guiding::phd2::{Phd2Client, Phd2Error, Phd2Guider, Phd2GuiderConfig, Phd2Timings};
use ferrosky_guiding::{
    DitherSpec, Guider, GuiderError, GuiderNotification, GuiderState, SettleSpec,
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[allow(clippy::struct_excessive_bools)] // a test fixture's switches
struct MockState {
    app_state: &'static str,
    calibrated: bool,
    lock: Option<(f64, f64)>,
    equipment: bool,
    profile: i32,
    frame: u64,
    /// method → (code, message) error responses.
    fail: HashMap<String, (i64, String)>,
    /// Requests received (method, params).
    log: Vec<(String, Value)>,
    /// Do not send `SettleDone` after a dither.
    swallow_settle_done: bool,
    /// Send a failed `SettleDone` after the next dither.
    fail_settle: bool,
    conn: Option<mpsc::UnboundedSender<Option<String>>>,
}

#[derive(Clone)]
struct MockPhd2 {
    port: u16,
    st: Arc<Mutex<MockState>>,
    _accept: Arc<JoinHandle<()>>,
}

fn ev(name: &str, mut fields: Value) -> String {
    let obj = fields.as_object_mut().expect("event fields are an object");
    obj.insert("Event".into(), json!(name));
    obj.insert("Timestamp".into(), json!(1_732_400_000.25));
    obj.insert("Host".into(), json!("MOCK"));
    obj.insert("Inst".into(), json!(1));
    fields.to_string()
}

fn guide_step(frame: u64, dx: f64) -> String {
    ev(
        "GuideStep",
        json!({"Frame": frame, "Time": frame as f64 * 0.5, "Mount": "On-camera",
            "dx": dx, "dy": -dx / 2.0, "RADistanceRaw": dx, "DECDistanceRaw": -dx / 2.0,
            "RADistanceGuide": dx * 0.7, "DECDistanceGuide": 0.0, "RADuration": 85,
            "RADirection": "West", "DECDuration": 0, "StarMass": 6211.0, "SNR": 33.6,
            "HFD": 2.4, "AvgDist": dx.abs(), "RALimited": false, "DecLimited": false,
            "ErrorCode": 0}),
    )
}

impl MockPhd2 {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let st = Arc::new(Mutex::new(MockState {
            app_state: "Stopped",
            calibrated: false,
            lock: None,
            equipment: false,
            profile: 1,
            frame: 0,
            fail: HashMap::new(),
            log: Vec::new(),
            swallow_settle_done: false,
            fail_settle: false,
            conn: None,
        }));
        let st2 = Arc::clone(&st);
        let accept = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                tokio::spawn(serve(sock, Arc::clone(&st2)));
            }
        });
        Self {
            port,
            st,
            _accept: Arc::new(accept),
        }
    }

    fn methods(&self) -> Vec<String> {
        self.st.lock().log.iter().map(|(m, _)| m.clone()).collect()
    }

    fn params_of(&self, method: &str) -> Option<Value> {
        self.st
            .lock()
            .log
            .iter()
            .rev()
            .find(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
    }

    /// Close the current connection from the server side.
    fn kick(&self) {
        if let Some(tx) = self.st.lock().conn.take() {
            let _ = tx.send(None);
        }
    }
}

fn send(tx: &mpsc::UnboundedSender<Option<String>>, line: String) {
    let _ = tx.send(Some(line));
}

async fn serve(sock: TcpStream, st: Arc<Mutex<MockState>>) {
    let (read, mut write) = sock.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Option<String>>();
    st.lock().conn = Some(tx.clone());
    let writer = tokio::spawn(async move {
        while let Some(Some(line)) = rx.recv().await {
            if write.write_all(line.as_bytes()).await.is_err()
                || write.write_all(b"\r\n").await.is_err()
            {
                break;
            }
        }
        let _ = write.shutdown().await;
    });
    // PHD2 greets every client with Version and AppState.
    send(
        &tx,
        ev(
            "Version",
            json!({"PHDVersion": "2.6.13", "PHDSubver": "", "OverlapSupport": true, "MsgVersion": 1}),
        ),
    );
    let state = st.lock().app_state;
    send(&tx, ev("AppState", json!({ "State": state })));

    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(req) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = req["id"].clone();
        let method = req["method"].as_str().unwrap_or_default().to_owned();
        let params = req.get("params").cloned().unwrap_or(Value::Null);
        let reply = handle(&st, &tx, &method, &params);
        let resp = match reply {
            Ok(result) => json!({"jsonrpc": "2.0", "result": result, "id": id}),
            Err((code, message)) => {
                json!({"jsonrpc": "2.0", "error": {"code": code, "message": message}, "id": id})
            }
        };
        send(&tx, resp.to_string());
    }
    drop(tx);
    let _ = writer.await;
}

#[allow(clippy::too_many_lines)] // one scripted PHD2 sequence per method
fn script(
    tx: &mpsc::UnboundedSender<Option<String>>,
    st: &Arc<Mutex<MockState>>,
    kind: &'static str,
) {
    let tx = tx.clone();
    let st = Arc::clone(st);
    tokio::spawn(async move {
        let pause = Duration::from_millis(15);
        match kind {
            "guide" => {
                let calibrated = st.lock().calibrated;
                if !calibrated {
                    st.lock().app_state = "Calibrating";
                    send(&tx, ev("StartCalibration", json!({"Mount": "On-camera"})));
                    for (i, dir) in ["West", "East", "North", "South"].iter().enumerate() {
                        tokio::time::sleep(pause).await;
                        send(
                            &tx,
                            ev(
                                "Calibrating",
                                json!({"Mount": "On-camera", "dir": dir, "dist": 3.0 * i as f64,
                                    "dx": 1.0, "dy": 0.5, "pos": [100.0 + i as f64, 100.0],
                                    "step": i + 1, "State": format!("{dir} calibration")}),
                            ),
                        );
                    }
                    tokio::time::sleep(pause).await;
                    st.lock().calibrated = true;
                    send(
                        &tx,
                        ev("CalibrationComplete", json!({"Mount": "On-camera"})),
                    );
                }
                st.lock().app_state = "Guiding";
                send(&tx, ev("StartGuiding", json!({})));
                send(&tx, ev("AppState", json!({"State": "Guiding"})));
                send(&tx, ev("SettleBegin", json!({})));
                for i in 0..5u32 {
                    tokio::time::sleep(pause).await;
                    let frame = {
                        let mut s = st.lock();
                        s.frame += 1;
                        s.frame
                    };
                    send(&tx, guide_step(frame, 0.8 - f64::from(i) * 0.15));
                    send(
                        &tx,
                        ev(
                            "Settling",
                            json!({"Distance": 0.8 - f64::from(i) * 0.15, "Time": i, "SettleTime": 1,
                                "StarLocked": true}),
                        ),
                    );
                }
                send(
                    &tx,
                    ev(
                        "SettleDone",
                        json!({"Status": 0, "TotalFrames": 5, "DroppedFrames": 0}),
                    ),
                );
            }
            "dither" => {
                let (swallow, fail) = {
                    let mut s = st.lock();
                    (s.swallow_settle_done, std::mem::take(&mut s.fail_settle))
                };
                send(&tx, ev("GuidingDithered", json!({"dx": 2.1, "dy": -1.4})));
                send(&tx, ev("SettleBegin", json!({})));
                for i in 0..4u32 {
                    tokio::time::sleep(pause).await;
                    let frame = {
                        let mut s = st.lock();
                        s.frame += 1;
                        s.frame
                    };
                    send(&tx, guide_step(frame, 2.5 - f64::from(i) * 0.6));
                    send(
                        &tx,
                        ev(
                            "Settling",
                            json!({"Distance": 2.5 - f64::from(i) * 0.6, "Time": i, "SettleTime": 1,
                                "StarLocked": true}),
                        ),
                    );
                }
                if fail {
                    send(
                        &tx,
                        ev(
                            "SettleDone",
                            json!({"Status": 1,
                            "Error": "timed-out waiting for guider to settle",
                            "TotalFrames": 4, "DroppedFrames": 1}),
                        ),
                    );
                } else if !swallow {
                    send(
                        &tx,
                        ev(
                            "SettleDone",
                            json!({"Status": 0, "TotalFrames": 4, "DroppedFrames": 0}),
                        ),
                    );
                }
            }
            "loop" => {
                for _ in 0..3 {
                    let frame = {
                        let mut s = st.lock();
                        s.frame += 1;
                        s.frame
                    };
                    send(&tx, ev("LoopingExposures", json!({"Frame": frame})));
                    tokio::time::sleep(pause).await;
                }
            }
            _ => {}
        }
    });
}

#[allow(clippy::too_many_lines)]
fn handle(
    st: &Arc<Mutex<MockState>>,
    tx: &mpsc::UnboundedSender<Option<String>>,
    method: &str,
    params: &Value,
) -> Result<Value, (i64, String)> {
    let mut s = st.lock();
    s.log.push((method.to_owned(), params.clone()));
    if let Some(e) = s.fail.get(method) {
        return Err(e.clone());
    }
    let ok = Ok(json!(0));
    match method {
        "get_profiles" => Ok(json!([{"id": 1, "name": "Default"}, {"id": 2, "name": "Simulator"}])),
        "get_profile" => Ok(if s.profile == 1 {
            json!({"id": 1, "name": "Default"})
        } else {
            json!({"id": 2, "name": "Simulator"})
        }),
        "set_profile" => {
            if s.equipment {
                return Err((1, "cannot set profile while equipment is connected".into()));
            }
            s.profile = i32::try_from(params[0].as_i64().unwrap_or(1)).unwrap_or(1);
            send(tx, ev("ConfigurationChange", json!({})));
            ok
        }
        "get_connected" => Ok(json!(s.equipment)),
        "set_connected" => {
            s.equipment = params[0].as_bool().unwrap_or(false);
            ok
        }
        "get_current_equipment" => Ok(json!({
            "camera": {"name": "Simulator", "connected": s.equipment},
            "mount": {"name": "On-camera", "connected": s.equipment}
        })),
        "get_pixel_scale" => Ok(json!(1.67)),
        "get_exposure" => Ok(json!(50)),
        "get_app_state" => Ok(json!(s.app_state)),
        "get_calibrated" => Ok(json!(s.calibrated)),
        "get_calibration_data" => Ok(json!({"xAngle": 179.2, "xRate": 7.5, "xParity": "+",
            "yAngle": 89.9, "yRate": 7.4, "yParity": "+", "declination": 12.5})),
        "get_lock_position" => Ok(s.lock.map_or(Value::Null, |(x, y)| json!([x, y]))),
        "get_camera_frame_size" => Ok(json!([1280, 960])),
        "get_search_region" => Ok(json!(15)),
        "loop" => {
            s.app_state = if s.lock.is_some() {
                "Selected"
            } else {
                "Looping"
            };
            drop(s);
            script(tx, st, "loop");
            ok
        }
        "find_star" => {
            if !matches!(s.app_state, "Looping" | "Selected") {
                return Err((1, "cannot find a star while not looping".into()));
            }
            s.lock = Some((321.5, 211.25));
            s.app_state = "Selected";
            send(tx, ev("StarSelected", json!({"X": 321.5, "Y": 211.25})));
            send(tx, ev("LockPositionSet", json!({"X": 321.5, "Y": 211.25})));
            Ok(json!([321.5, 211.25]))
        }
        "guide" => {
            if !s.equipment {
                return Err((1, "equipment not connected".into()));
            }
            if s.lock.is_none() {
                s.lock = Some((321.5, 211.25));
                send(tx, ev("StarSelected", json!({"X": 321.5, "Y": 211.25})));
                send(tx, ev("LockPositionSet", json!({"X": 321.5, "Y": 211.25})));
            }
            if params["recalibrate"].as_bool() == Some(true) {
                s.calibrated = false;
            }
            drop(s);
            script(tx, st, "guide");
            ok
        }
        "dither" => {
            if s.app_state != "Guiding" {
                return Err((1, "cannot dither when not guiding".into()));
            }
            drop(s);
            script(tx, st, "dither");
            ok
        }
        "set_paused" => {
            let p = params[0].as_bool().unwrap_or(false);
            s.app_state = if p { "Paused" } else { "Guiding" };
            send(tx, ev(if p { "Paused" } else { "Resumed" }, json!({})));
            ok
        }
        "stop_capture" => {
            if s.app_state == "Guiding" {
                send(tx, ev("GuidingStopped", json!({})));
            }
            s.app_state = "Stopped";
            s.lock = None;
            send(tx, ev("LockPositionLost", json!({})));
            send(tx, ev("LoopingExposuresStopped", json!({})));
            ok
        }
        "clear_calibration" => {
            s.calibrated = false;
            ok
        }
        _ => Err((-32601, "method not found".into())),
    }
}

fn fast_config(port: u16) -> Phd2GuiderConfig {
    Phd2GuiderConfig {
        host: "127.0.0.1".into(),
        port,
        instance: 1,
        auto_launch: false,
        profile: Some("Simulator".into()),
        timings: Phd2Timings {
            connect_timeout: Duration::from_secs(2),
            rpc_timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(20),
            settle_failsafe_extra: Duration::from_millis(300),
            loop_start_delay: Duration::from_millis(50),
            exposure_extra: Duration::from_millis(10),
            calibration_start_delay: Duration::from_millis(30),
            star_select_timeout: Duration::from_secs(2),
            retry_delays: (Duration::from_millis(10), Duration::from_millis(10)),
            stop_timeout: Duration::from_secs(2),
            pause_timeout: Duration::from_secs(2),
            launch_timeout: Duration::from_secs(2),
            shutdown_grace: Duration::from_secs(2),
        },
        start_guiding_timeout: Duration::from_secs(3),
        ..Phd2GuiderConfig::default()
    }
}

const SETTLE: SettleSpec = SettleSpec {
    pixels: 1.5,
    time_s: 1.0,
    timeout_s: 3.0,
};

async fn wait_state(g: &Phd2Guider, state: GuiderState) {
    let mut rx = g.status();
    tokio::time::timeout(Duration::from_secs(3), rx.wait_for(|s| s.state == state))
        .await
        .expect("state reached in time")
        .expect("status channel open");
}

#[tokio::test]
async fn client_rpc_events_and_errors() {
    let mock = MockPhd2::start().await;
    let client = Phd2Client::new();
    let mut events = client.subscribe();
    assert_eq!(
        client.rpc("get_app_state", Value::Null).await,
        Err(Phd2Error::NotConnected)
    );
    client
        .connect("127.0.0.1", mock.port, Duration::from_secs(2))
        .await
        .unwrap();
    // Connected, Version, AppState.
    let mut names = Vec::new();
    for _ in 0..3 {
        let e = tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        names.push(format!("{e:?}").chars().take(30).collect::<String>());
    }
    assert!(names[0].starts_with("Connected"));
    assert_eq!(client.version().unwrap().phd_version, "2.6.13");
    assert_eq!(client.get_search_region().await.unwrap(), 15);
    assert_eq!(client.get_camera_frame_size().await.unwrap(), (1280, 960));
    assert_eq!(client.get_profiles().await.unwrap().len(), 2);
    // Generic passthrough and JSON-RPC errors.
    assert_eq!(
        client.rpc("get_pixel_scale", Value::Null).await.unwrap(),
        json!(1.67)
    );
    assert_eq!(
        client.rpc("get_variable_delay_settings", Value::Null).await,
        Err(Phd2Error::Rpc {
            code: -32601,
            message: "method not found".into()
        })
    );
    let err = client.find_star(None).await.unwrap_err();
    assert!(matches!(err, Phd2Error::Rpc { code: 1, .. }), "{err:?}");
    // Concurrent requests are matched by id.
    let (a, b, c) = tokio::join!(
        client.get_exposure(),
        client.get_calibrated(),
        client.get_search_region()
    );
    assert_eq!((a.unwrap(), b.unwrap(), c.unwrap()), (50, false, 15));
    client.disconnect().await;
    assert!(!client.is_connected());
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one end-to-end session
async fn guider_full_flow() {
    let mock = MockPhd2::start().await;
    let g = Phd2Guider::new(fast_config(mock.port));
    let mut notes = g.notifications();
    let ct = CancellationToken::new();
    g.connect(&ct).await.unwrap();

    // Profile switched to "Simulator" the PINS way, equipment connected.
    let m = mock.methods();
    let sp = m
        .iter()
        .position(|x| x == "set_profile")
        .expect("set_profile sent");
    let disc = m
        .iter()
        .position(|x| x == "set_connected")
        .expect("equipment disconnect");
    assert!(disc < sp);
    assert_eq!(mock.params_of("set_profile"), Some(json!([2])));
    assert_eq!(mock.params_of("set_connected"), Some(json!([true])));
    let st = g.status().borrow().clone();
    assert!(st.connected);
    assert_eq!(st.state, GuiderState::Stopped);
    assert_eq!(st.camera_name.as_deref(), Some("Simulator"));
    assert_eq!(st.pixel_scale_arcsec, Some(1.67));
    assert_eq!(st.exposure_s, Some(0.05));
    let info = g.connection_info();
    assert_eq!(info.version.as_deref(), Some("2.6.13"));
    assert_eq!(g.profiles().1.unwrap().name, "Simulator");

    // Loop and auto-select.
    g.start_looping().await.unwrap();
    wait_state(&g, GuiderState::Looping).await;
    g.auto_select_star().await.unwrap();
    wait_state(&g, GuiderState::Selected).await;
    assert_eq!(g.status().borrow().lock_position.map(|l| l.x), Some(321.5));

    // Guide: calibrates first, then waits for the settle.
    let report = g.start_guiding(false, SETTLE, &ct).await.unwrap();
    assert!(report.success, "{report:?}");
    assert_eq!(report.total_frames, 5);
    assert_eq!(
        mock.params_of("guide"),
        Some(json!({"settle": {"pixels": 1.5, "time": 1, "timeout": 3}, "recalibrate": false}))
    );
    let st = g.status().borrow().clone();
    assert_eq!(st.state, GuiderState::Guiding);
    assert!(!st.settling);
    assert!(st.calibrated);
    let rms = st.rms.expect("rms from guide steps");
    assert!(rms.total_px > 0.0 && (rms.ra_arcsec - rms.ra_px * 1.67).abs() < 1e-9);
    let steps = g.steps_after(0, 100);
    assert_eq!(steps.len(), 5);
    assert!(steps.windows(2).all(|w| w[1].seq > w[0].seq));
    assert_eq!(g.steps_after(steps[2].seq, 1).len(), 1);
    assert!(
        g.rms_window(steps[0].time, jiff::Timestamp::now())
            .is_some()
    );

    // Calibration data arrives asynchronously after CalibrationComplete.
    let mut saw_cal = false;
    let mut saw_cal_step = false;
    let mut saw_settle_done = false;
    while let Ok(n) = notes.try_recv() {
        match n {
            GuiderNotification::CalibrationStep { .. } => saw_cal_step = true,
            GuiderNotification::CalibrationComplete(_) => saw_cal = true,
            GuiderNotification::SettleDone(_) => saw_settle_done = true,
            _ => {}
        }
    }
    assert!(saw_cal_step && saw_settle_done);
    if !saw_cal {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let cal = g.calibration().expect("calibration read");
    assert!((cal.ra_angle_deg - 179.2).abs() < 1e-9);
    assert_eq!(cal.declination_deg, Some(12.5));

    // Already guiding: start_guiding returns at once.
    assert!(g.start_guiding(false, SETTLE, &ct).await.unwrap().success);

    // Dither with settle.
    let d = DitherSpec {
        pixels: 3.0,
        ra_only: false,
        settle: SETTLE,
    };
    let report = g.dither(d, &ct).await.unwrap();
    assert!(report.success);
    assert_eq!(
        mock.params_of("dither"),
        Some(json!({"amount": 3.0, "raOnly": false,
            "settle": {"pixels": 1.5, "time": 1, "timeout": 3}}))
    );

    // Failed settle is reported, not an error.
    mock.st.lock().fail_settle = true;
    let report = g.dither(d, &ct).await.unwrap();
    assert!(!report.success);
    assert_eq!(report.dropped_frames, 1);
    assert!(report.error.unwrap().contains("timed-out"));

    // Missing SettleDone: PINS failsafe (timeout + extra) gives up with a warning.
    mock.st.lock().swallow_settle_done = true;
    let quick = DitherSpec {
        settle: SettleSpec {
            timeout_s: 0.2,
            ..SETTLE
        },
        ..d
    };
    let report = g.dither(quick, &ct).await.unwrap();
    assert!(!report.success);
    assert!(report.error.unwrap().contains("SettleDone"));
    assert!(!g.status().borrow().settling);
    mock.st.lock().swallow_settle_done = false;

    // Cancellation during a settle.
    let ct2 = CancellationToken::new();
    let c2 = ct2.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        c2.cancel();
    });
    mock.st.lock().swallow_settle_done = true;
    assert_eq!(g.dither(d, &ct2).await, Err(GuiderError::Cancelled));
    mock.st.lock().swallow_settle_done = false;

    // Pause and resume.
    g.set_paused(true).await.unwrap();
    wait_state(&g, GuiderState::Paused).await;
    g.set_paused(false).await.unwrap();
    wait_state(&g, GuiderState::Guiding).await;

    // Stop.
    g.stop_guiding().await.unwrap();
    wait_state(&g, GuiderState::Stopped).await;
    // Dither while stopped is refused like PINS.
    assert!(matches!(
        g.dither(d, &ct).await,
        Err(GuiderError::InvalidState(_))
    ));
    // Stop when already stopped is a no-op.
    g.stop_guiding().await.unwrap();

    // Error response from guide surfaces as a failure.
    mock.st
        .lock()
        .fail
        .insert("guide".into(), (1, "no star selected".into()));
    let err = g.start_guiding(true, SETTLE, &ct).await.unwrap_err();
    assert!(
        matches!(&err, GuiderError::Failed(m) if m.contains("no star selected")),
        "{err:?}"
    );

    g.clear_calibration().await.unwrap();
    assert!(g.calibration().is_none());
    assert_eq!(mock.params_of("clear_calibration"), Some(json!(["both"])));

    g.disconnect().await.unwrap();
    let st = g.status().borrow().clone();
    assert!(!st.connected);
    assert_eq!(st.state, GuiderState::Disconnected);
}

#[tokio::test]
async fn robust_to_unknown_and_malformed_lines() {
    let mock = MockPhd2::start().await;
    let g = Phd2Guider::new(fast_config(mock.port));
    g.connect(&CancellationToken::new()).await.unwrap();
    let tx = mock.st.lock().conn.clone().unwrap();
    send(&tx, "not json at all".into());
    send(&tx, "{\"broken\": ".into());
    send(
        &tx,
        ev("GuideParamChange", json!({"Name": "x", "Value": 1})),
    );
    send(&tx, ev("LockPositionShiftLimitReached", json!({})));
    send(
        &tx,
        json!({"jsonrpc": "2.0", "result": 0, "id": 999_999}).to_string(),
    );
    send(
        &tx,
        ev(
            "Alert",
            json!({"Msg": "Star lost - low mass", "Type": "warning"}),
        ),
    );
    let mut rx = g.status();
    tokio::time::timeout(
        Duration::from_secs(2),
        rx.wait_for(|s| s.last_error.as_deref() == Some("PHD2: Star lost - low mass")),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(g.client().is_connected());
    assert_eq!(g.client().get_search_region().await.unwrap(), 15);
}

#[tokio::test]
async fn connection_loss_and_reconnect() {
    let mock = MockPhd2::start().await;
    let g = Phd2Guider::new(fast_config(mock.port));
    let ct = CancellationToken::new();
    g.connect(&ct).await.unwrap();
    assert!(g.status().borrow().connected);

    mock.kick();
    wait_state(&g, GuiderState::Disconnected).await;
    let st = g.status().borrow().clone();
    assert!(!st.connected);
    assert!(st.last_error.is_some());
    assert_eq!(g.start_looping().await, Err(GuiderError::NotConnected));

    g.connect(&ct).await.unwrap();
    assert!(g.status().borrow().connected);
    g.start_looping().await.unwrap();
    wait_state(&g, GuiderState::Looping).await;
    g.disconnect().await.unwrap();
}

#[tokio::test]
async fn connect_failure_and_missing_profile() {
    // Nothing listens on this port.
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let g = Phd2Guider::new(fast_config(port));
    assert!(g.connect(&CancellationToken::new()).await.is_err());
    assert_eq!(g.status().borrow().state, GuiderState::Disconnected);

    // Unknown profile: PINS warns and keeps the active one.
    let mock = MockPhd2::start().await;
    let mut cfg = fast_config(mock.port);
    cfg.profile = Some("Nope".into());
    let g = Phd2Guider::new(cfg);
    g.connect(&CancellationToken::new()).await.unwrap();
    assert!(!mock.methods().contains(&"set_profile".to_owned()));
    assert!(
        g.status()
            .borrow()
            .last_error
            .as_deref()
            .unwrap_or("")
            .contains("Nope")
    );
    g.disconnect().await.unwrap();
}
