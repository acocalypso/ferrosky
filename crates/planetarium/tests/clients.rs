// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Test/Planetarium/StellariumTest.cs

//! Every client against a fake server on `127.0.0.1:0` that replays recorded answers: target,
//! site, rotation, empty selection, garbage and a silent peer.

use ferrosky_core::clock::ManualClock;
use ferrosky_planetarium::{Client, Config, Error, Kind, Planetarium};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const SHORT: Duration = Duration::from_millis(400);

/// What a fake peer does with a question.
enum Reply {
    /// Answer with this text (TCP) or body (HTTP, status 200).
    Text(String),
    /// HTTP only: answer with this status and body.
    Http(u16, String),
    /// Read the question and never answer.
    Silent,
}

fn text(answer: &str) -> Reply {
    Reply::Text(answer.to_owned())
}

struct Fake {
    port: u16,
    questions: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn asked(&self) -> Vec<String> {
        self.questions.lock().unwrap().clone()
    }
}

async fn fake(http: bool, handler: impl Fn(&str) -> Reply + Send + Sync + 'static) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let questions = Arc::new(Mutex::new(Vec::new()));
    let log = questions.clone();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let handler = handler.clone();
            let log = log.clone();
            tokio::spawn(async move {
                let mut received = Vec::new();
                let mut buffer = [0_u8; 2048];
                loop {
                    let Ok(n) = stream.read(&mut buffer).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    received.extend_from_slice(&buffer[..n]);
                    if !http || received.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let question = String::from_utf8_lossy(&received).into_owned();
                let question = if http {
                    question
                        .lines()
                        .next()
                        .and_then(|line| line.split(' ').nth(1))
                        .unwrap_or_default()
                        .to_owned()
                } else {
                    question
                };
                log.lock().unwrap().push(question.clone());
                let (status, body) = match handler(&question) {
                    Reply::Silent => {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    Reply::Text(body) => (200, body),
                    Reply::Http(status, body) => (status, body),
                };
                let answer = if http {
                    format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    body
                };
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Fake { port, questions }
}

fn client(kind: Kind, port: u16) -> Client {
    client_with(kind, port, false)
}

fn client_with(kind: Kind, port: u16, use_selected_object: bool) -> Client {
    let config = Config {
        kind,
        host: "127.0.0.1".into(),
        port,
        use_selected_object,
        timeout: SHORT,
    };
    // 2026-12-21 00:00 UTC
    let clock = Arc::new(ManualClock::new("2026-12-21T00:00:00Z".parse().unwrap()));
    Client::new(&config, clock)
}

fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not within {tolerance} of {expected}"
    );
}

/// A client that waits long enough for the operating system to refuse a connection (Windows
/// retries a refused loopback connection for about a second).
fn patient(kind: Kind, port: u16) -> Client {
    let config = Config {
        timeout: Duration::from_secs(10),
        host: "127.0.0.1".into(),
        port,
        ..Config::local(kind)
    };
    Client::new(
        &config,
        Arc::new(ManualClock::new("2026-12-21T00:00:00Z".parse().unwrap())),
    )
}

/// A port nobody listens on.
async fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn default_ports_match_nina() {
    let ports: Vec<u16> = Kind::ALL.iter().map(|k| k.default_port()).collect();
    assert_eq!(ports, [8090, 3292, 3040, 7700, 5876]);
    assert_eq!(
        Config::local(Kind::Stellarium).timeout,
        Duration::from_secs(5)
    );
}

// ---- Stellarium ----------------------------------------------------------------------------

const OCULARS_ON: &str = "{\"Oculars.enableCCD\":{\"typeString\":\"bool\",\"value\":true},\"Oculars.selectedCCDRotationAngle\":{\"typeString\":\"double\",\"value\":-246}}";
const OCULARS_OFF: &str = "{\"Oculars.enableCCD\":{\"typeString\":\"bool\",\"value\":false},\"Oculars.selectedCCDRotationAngle\":{\"typeString\":\"double\",\"value\":10}}";
const M42_INFO: &str = "{\"found\":true,\"name\":\"M42\",\"localized-name\":\"Orion Nebula\",\"raJ2000\":83.82208,\"decJ2000\":-5.39111,\"type\":\"cluster associated with nebulosity\"}";
// Stellarium >= 0.20 sends the vectors as strings, and a negative y gives a negative right ascension.
const VIEW: &str = "{\"altAz\":\"[-0.952086, 0.188428, 0.240887]\",\"j2000\":\"[0.266389, -0.258249, 0.928625]\",\"jNow\":\"[0.264699, -0.256746, 0.929525]\"}";
const STATUS: &str = "{\"location\":{\"altitude\":0,\"latitude\":33.02870178222656,\"longitude\":-117.08460235595703,\"name\":\"San Diego\"},\"selectioninfo\":\"\"}";

fn stellarium_replies(ocular: bool, selection: Option<&'static str>) -> impl Fn(&str) -> Reply {
    move |route| match route {
        r if r.starts_with("/api/stelproperty/list") => {
            text(if ocular { OCULARS_ON } else { OCULARS_OFF })
        }
        r if r.starts_with("/api/objects/info") => {
            selection.map_or_else(|| Reply::Http(404, "no object".into()), text)
        }
        "/api/main/view" => text(VIEW),
        "/api/main/status" => text(STATUS),
        _ => Reply::Http(404, String::new()),
    }
}

#[tokio::test]
async fn stellarium_reports_the_selected_object() {
    let server = fake(true, stellarium_replies(false, Some(M42_INFO))).await;
    let stellarium = client(Kind::Stellarium, server.port);
    assert_eq!(stellarium.name(), "Stellarium");
    assert!(stellarium.can_get_rotation());
    let target = stellarium.target().await.unwrap();
    assert_eq!(target.name.as_deref(), Some("Orion Nebula"));
    near(target.ra_deg, 83.82208, 1e-9);
    near(target.dec_deg, -5.39111, 1e-9);
}

#[tokio::test]
async fn stellarium_wraps_a_negative_selected_right_ascension() {
    let info =
        "{\"name\":\"Iris Nebula\",\"raJ2000\":-44.596316809094915,\"decJ2000\":68.16330033167878}";
    let server = fake(true, move |r| {
        if r.starts_with("/api/objects/info") {
            text(info)
        } else {
            text(OCULARS_OFF)
        }
    })
    .await;
    let target = client(Kind::Stellarium, server.port)
        .target()
        .await
        .unwrap();
    near(target.ra_deg, 315.403_683_190_905, 1e-9);
    assert_eq!(target.name.as_deref(), Some("Iris Nebula"));
}

#[tokio::test]
async fn stellarium_without_a_selection_reads_the_view_centre() {
    let server = fake(true, stellarium_replies(false, None)).await;
    let target = client(Kind::Stellarium, server.port)
        .target()
        .await
        .unwrap();
    assert_eq!(target.name, None);
    // atan2(-0.258249, 0.266389) is negative; the port keeps the right ascension in 0..360.
    near(target.ra_deg, 315.8889, 1e-3);
    near(target.dec_deg, 68.2215, 1e-3);
    assert!(server.asked().iter().any(|r| r == "/api/main/view"));
}

#[tokio::test]
async fn stellarium_with_the_ocular_frame_reports_the_view_centre_and_the_selected_name() {
    let server = fake(true, stellarium_replies(true, Some(M42_INFO))).await;
    let stellarium = client(Kind::Stellarium, server.port);
    let target = stellarium.target().await.unwrap();
    assert_eq!(target.name.as_deref(), Some("Orion Nebula"));
    near(target.dec_deg, 68.2215, 1e-3);
    near(stellarium.rotation().await.unwrap().unwrap(), 246.0, 1e-9);
}

#[tokio::test]
async fn stellarium_rotation_needs_the_ocular_frame() {
    let server = fake(true, stellarium_replies(false, None)).await;
    assert_eq!(
        client(Kind::Stellarium, server.port).rotation().await,
        Ok(None)
    );
}

#[tokio::test]
async fn stellarium_site() {
    let server = fake(true, stellarium_replies(false, None)).await;
    let site = client(Kind::Stellarium, server.port).site().await.unwrap();
    near(site.latitude_deg, 33.028_701_782_226_56, 1e-12);
    near(site.longitude_deg, -117.084_602_355_957_03, 1e-12);
    near(site.elevation_m, 0.0, 1e-12);
}

#[tokio::test]
async fn stellarium_garbage_is_a_bad_answer() {
    let server = fake(true, |r| {
        if r.starts_with("/api/stelproperty/list") {
            text(OCULARS_ON)
        } else {
            text("<html>this is not stellarium</html>")
        }
    })
    .await;
    let stellarium = client(Kind::Stellarium, server.port);
    assert!(matches!(
        stellarium.target().await,
        Err(Error::BadAnswer(_))
    ));
    assert!(matches!(stellarium.site().await, Err(Error::BadAnswer(_))));
}

#[tokio::test]
async fn stellarium_silent_peer_times_out_and_closed_port_is_unreachable() {
    let server = fake(true, |_| Reply::Silent).await;
    let started = std::time::Instant::now();
    let result = client(Kind::Stellarium, server.port).site().await;
    assert!(matches!(result, Err(Error::Timeout { .. })), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let port = closed_port().await;
    let result = patient(Kind::Stellarium, port).target().await;
    assert!(
        matches!(result, Err(Error::Unreachable { .. })),
        "{result:?}"
    );
}

// ---- Cartes du Ciel ------------------------------------------------------------------------

const CDC_J2000: &str = "OK! 05h35m17.3s\t-05d23m28s\tNebula\tM42\tmag 4.0\tEquinox:2000.0\r\n";
const CDC_SITE: &str =
    "OK!OBS-LAT:+48d08m00.0s OBS-LON:-011d34m00.0s OBS-ALT:520m OBS-NAME:Home\r\n";

#[tokio::test]
async fn cartes_du_ciel_reports_the_selected_object_and_site() {
    let server = fake(false, |q| match q.trim() {
        "GETSELECTEDOBJECT" => text(CDC_J2000),
        "GETOBS" => text(CDC_SITE),
        _ => text("Failed!"),
    })
    .await;
    let cdc = client(Kind::CartesDuCiel, server.port);
    assert_eq!(cdc.name(), "Cartes Du Ciel");
    assert!(!cdc.can_get_rotation());
    let target = cdc.target().await.unwrap();
    assert_eq!(target.name.as_deref(), Some("M42"));
    near(
        target.ra_deg,
        (5.0 + 35.0 / 60.0 + 17.3 / 3600.0) * 15.0,
        1e-9,
    );
    near(target.dec_deg, -(5.0 + 23.0 / 60.0 + 28.0 / 3600.0), 1e-9);
    let site = cdc.site().await.unwrap();
    near(site.latitude_deg, 48.133_333_333, 1e-8);
    // CdC counts longitude positive to the west.
    near(site.longitude_deg, 11.566_666_667, 1e-8);
    near(site.elevation_m, 520.0, 1e-9);
    assert_eq!(cdc.rotation().await, Ok(None));
}

#[tokio::test]
async fn cartes_du_ciel_converts_the_equinox_of_date_to_j2000() {
    let answer = "OK! 05h35m17.3s\t-05d23m28s\tNebula\tM42\tEquinox:Date\r\n";
    let server = fake(false, move |_| text(answer)).await;
    let target = client(Kind::CartesDuCiel, server.port)
        .target()
        .await
        .unwrap();
    // The same numbers read as J2000 are 05h35m17.3s; of date they precess back by about
    // 26.98 years of precession (about 0.37 degrees in right ascension at this declination).
    let as_j2000 = (5.0 + 35.0 / 60.0 + 17.3 / 3600.0) * 15.0;
    let shift = as_j2000 - target.ra_deg;
    assert!((0.25..0.5).contains(&shift), "shift {shift}");
}

#[tokio::test]
async fn cartes_du_ciel_without_a_selection_reads_the_chart_centre() {
    let server = fake(false, |q| match q.trim() {
        "GETSELECTEDOBJECT" => text("OK!\r\n"),
        "GETRA F" => text("OK!12.5\r\n"),
        "GETDEC F" => text("OK!+41.25\r\n"),
        "GETCHARTEQSYS F" => text("OK!J2000\r\n"),
        _ => text("Failed!"),
    })
    .await;
    let target = client(Kind::CartesDuCiel, server.port)
        .target()
        .await
        .unwrap();
    assert_eq!(target.name, None);
    near(target.ra_deg, 187.5, 1e-9);
    near(target.dec_deg, 41.25, 1e-9);
    assert!(server.asked().iter().any(|q| q.starts_with("GETRA F")));
}

#[tokio::test]
async fn cartes_du_ciel_with_nothing_at_all_reports_no_selection() {
    let server = fake(false, |_| text("Failed! no chart")).await;
    let result = client(Kind::CartesDuCiel, server.port).target().await;
    assert_eq!(result, Err(Error::NoSelection));
}

#[tokio::test]
async fn cartes_du_ciel_garbage_timeout_and_closed_port() {
    let server = fake(false, |q| {
        if q.starts_with("GETOBS") {
            text("OK!what is this")
        } else {
            text("OK!\tgarbage\tmore\tx\tEquinox:2000")
        }
    })
    .await;
    let cdc = client(Kind::CartesDuCiel, server.port);
    assert_eq!(cdc.target().await, Err(Error::NoSelection));
    assert!(matches!(cdc.site().await, Err(Error::BadAnswer(_))));
    let silent = fake(false, |_| Reply::Silent).await;
    let result = client(Kind::CartesDuCiel, silent.port).target().await;
    assert!(matches!(result, Err(Error::Timeout { .. })), "{result:?}");
    let port = closed_port().await;
    let result = patient(Kind::CartesDuCiel, port).site().await;
    assert!(
        matches!(result, Err(Error::Unreachable { .. })),
        "{result:?}"
    );
}

// ---- TheSkyX -------------------------------------------------------------------------------

fn tsx_replies(selected: &'static str, centre: &'static str) -> impl Fn(&str) -> Reply {
    move |script| {
        if script.contains("sky6ObjectInformation") {
            text(selected)
        } else if script.contains("sky6StarChart.RightAscension") {
            text(centre)
        } else if script.contains("DocumentProperty") {
            text("48.1333,-11.5667,520|No error. Error = 0.")
        } else if script.contains("sky6MyFOVs") {
            text("33.5|No error. Error = 0.")
        } else {
            text("|Error = 1.")
        }
    }
}

#[tokio::test]
async fn theskyx_reports_the_selected_object_the_chart_centre_the_site_and_the_rotation() {
    let server = fake(
        false,
        tsx_replies(
            "5.588,-5.391,M 42|No error. Error = 0.",
            "5.5881,-5.3912|No error. Error = 0.",
        ),
    )
    .await;
    let selected = client_with(Kind::TheSkyX, server.port, true);
    assert!(selected.can_get_rotation());
    let target = selected.target().await.unwrap();
    assert_eq!(target.name.as_deref(), Some("M 42"));
    near(target.ra_deg, 5.588 * 15.0, 1e-9);
    near(target.dec_deg, -5.391, 1e-9);
    // NINA only reads the rotation with "use selected object" off.
    assert_eq!(selected.rotation().await, Ok(None));
    let centre = client_with(Kind::TheSkyX, server.port, false);
    let target = centre.target().await.unwrap();
    assert_eq!(target.name, None);
    near(target.ra_deg, 5.5881 * 15.0, 1e-9);
    near(centre.rotation().await.unwrap().unwrap(), 33.5, 1e-9);
    let site = centre.site().await.unwrap();
    near(site.latitude_deg, 48.1333, 1e-9);
    near(site.longitude_deg, 11.5667, 1e-9);
    near(site.elevation_m, 520.0, 1e-9);
}

#[tokio::test]
async fn theskyx_empty_selection_error_status_garbage_and_nan_rotation() {
    let server = fake(false, tsx_replies("0,0,|No error. Error = 0.", "oops")).await;
    let selected = client_with(Kind::TheSkyX, server.port, true);
    assert_eq!(selected.target().await, Err(Error::NoSelection));
    let centre = client_with(Kind::TheSkyX, server.port, false);
    assert!(matches!(centre.target().await, Err(Error::BadAnswer(_))));
    let failing = fake(
        false,
        tsx_replies("1,2,x|Error = 1. Not found.", "1,2|Error = 7."),
    )
    .await;
    assert!(matches!(
        client_with(Kind::TheSkyX, failing.port, true)
            .target()
            .await,
        Err(Error::BadAnswer(_))
    ));
    let nan = fake(false, |_| text("NaN|No error. Error = 0.")).await;
    assert_eq!(client(Kind::TheSkyX, nan.port).rotation().await, Ok(None));
    let silent = fake(false, |_| Reply::Silent).await;
    let result = client(Kind::TheSkyX, silent.port).site().await;
    assert!(matches!(result, Err(Error::Timeout { .. })), "{result:?}");
}

#[tokio::test]
async fn theskyx_sends_the_framed_script() {
    let server = fake(false, tsx_replies("", "1,2|No error. Error = 0.")).await;
    let _ = client(Kind::TheSkyX, server.port).target().await;
    let asked = server.asked();
    assert!(asked[0].starts_with("/* Java Script */\r\n/* Socket Start Packet */\r\n"));
    assert!(asked[0].ends_with("/* Socket End Packet */"));
}

// ---- HNSKY ---------------------------------------------------------------------------------

#[tokio::test]
async fn hnsky_reports_target_and_site() {
    let server = fake(false, |q| match q.trim() {
        // 05h35m17s = 1.46 rad, -5.39 deg = -0.0941 rad (a decimal comma, as a German system writes)
        "GET_TARGET" => text("1.4627,-0.09408 M42 0.0\r\n"),
        "GET_LOCATION" => text("-0.2019 0.8401 2461400.5\r\n"),
        _ => text("?"),
    })
    .await;
    let hnsky = client(Kind::Hnsky, server.port);
    assert_eq!(hnsky.name(), "HNSKY");
    assert!(!hnsky.can_get_rotation());
    // The comma-separated pair above is one token; use the space-separated recording instead.
    assert!(hnsky.target().await.is_err());
    let good = fake(false, |q| match q.trim() {
        "GET_TARGET" => text("1.4627 -0.09408 M42 0.0\r\n"),
        _ => text("?"),
    })
    .await;
    let target = client(Kind::Hnsky, good.port).target().await.unwrap();
    assert_eq!(target.name.as_deref(), Some("M42"));
    near(target.ra_deg, 1.4627_f64.to_degrees(), 1e-9);
    near(target.dec_deg, (-0.09408_f64).to_degrees(), 1e-9);
    let site = hnsky.site().await.unwrap();
    near(site.latitude_deg, 0.8401_f64.to_degrees(), 1e-9);
    // HNSKY counts longitude positive to the west.
    near(site.longitude_deg, 0.2019_f64.to_degrees(), 1e-9);
    assert_eq!(hnsky.rotation().await, Ok(None));
}

#[tokio::test]
async fn hnsky_empty_selection_garbage_and_timeout() {
    let none = fake(false, |_| text("?\r\n")).await;
    assert_eq!(
        client(Kind::Hnsky, none.port).target().await,
        Err(Error::NoSelection)
    );
    let garbage = fake(false, |_| text("hello world nonsense here")).await;
    assert!(matches!(
        client(Kind::Hnsky, garbage.port).target().await,
        Err(Error::BadAnswer(_))
    ));
    assert!(matches!(
        client(Kind::Hnsky, garbage.port).site().await,
        Err(Error::BadAnswer(_))
    ));
    let silent = fake(false, |_| Reply::Silent).await;
    assert!(matches!(
        client(Kind::Hnsky, silent.port).target().await,
        Err(Error::Timeout { .. })
    ));
}

// ---- C2A -----------------------------------------------------------------------------------

#[tokio::test]
async fn c2a_reports_target_and_site() {
    let server = fake(false, |q| match q.trim() {
        "GetRa;GetDe;" => text("5,5881;-5,3912;M42\r\n"),
        "GetLatitude;GetLongitude;" => text("48.1333;11.5667\r\n"),
        _ => text(""),
    })
    .await;
    let c2a = client(Kind::C2a, server.port);
    assert_eq!(c2a.name(), "C2A");
    assert!(!c2a.can_get_rotation());
    let target = c2a.target().await.unwrap();
    assert_eq!(target.name.as_deref(), Some("M42"));
    near(target.ra_deg, 5.5881 * 15.0, 1e-9);
    near(target.dec_deg, -5.3912, 1e-9);
    let site = c2a.site().await.unwrap();
    near(site.latitude_deg, 48.1333, 1e-9);
    near(site.longitude_deg, 11.5667, 1e-9);
    assert_eq!(c2a.rotation().await, Ok(None));
}

#[tokio::test]
async fn c2a_empty_answer_garbage_and_timeout() {
    let empty = fake(false, |_| text("")).await;
    let c2a = client(Kind::C2a, empty.port);
    assert_eq!(c2a.target().await, Err(Error::NoSelection));
    assert!(matches!(c2a.site().await, Err(Error::BadAnswer(_))));
    let garbage = fake(false, |_| text("lorem;ipsum;dolor")).await;
    assert!(matches!(
        client(Kind::C2a, garbage.port).target().await,
        Err(Error::BadAnswer(_))
    ));
    let silent = fake(false, |_| Reply::Silent).await;
    assert!(matches!(
        client(Kind::C2a, silent.port).site().await,
        Err(Error::Timeout { .. })
    ));
}
