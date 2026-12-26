// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The serial and gpsd readers against a scripted `SerialLink` and a fake gpsd on loopback.

use ferrosky_dev_serial::link::SerialLink;
use ferrosky_gnss::{
    GnssError, GnssEvent, GnssReader, GnssSource, ReaderEnv, ReaderOptions, SerialOpener,
};
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn sentence(payload: &str) -> String {
    let sum = payload.bytes().fold(0u8, |a, b| a ^ b);
    format!("${payload}*{sum:02X}\r")
}

fn fast() -> ReaderOptions {
    ReaderOptions {
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_millis(40),
        sentence_wait: Duration::from_millis(400),
        probe_wait: Duration::from_millis(300),
        gpsd_silence: Duration::from_millis(600),
        retry_min: Duration::from_millis(50),
        retry_max: Duration::from_millis(200),
    }
}

fn env(opener: Arc<dyn SerialOpener>) -> ReaderEnv {
    ReaderEnv {
        opener,
        now: Arc::new(jiff::Timestamp::now),
        options: fast(),
    }
}

/// A port that replays lines and then stays silent.
struct ScriptedLink {
    lines: VecDeque<String>,
}

impl SerialLink for ScriptedLink {
    fn write_all(&mut self, _data: &[u8]) -> io::Result<()> {
        Ok(())
    }
    fn read_line(&mut self) -> io::Result<String> {
        if let Some(line) = self.lines.pop_front() {
            return Ok(line);
        }
        std::thread::sleep(Duration::from_millis(5));
        Err(io::Error::new(io::ErrorKind::TimedOut, "silent"))
    }
    fn read_until(&mut self, _delimiter: u8) -> io::Result<String> {
        self.read_line()
    }
    fn read_available(&mut self) -> io::Result<Vec<u8>> {
        Ok(Vec::new())
    }
    fn discard_input(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Ports with a fixed baud rate they answer at; other rates produce garbage.
struct Opener {
    ports: Vec<(&'static str, u32, Vec<String>)>,
    opened: Mutex<Vec<(String, u32)>>,
}

impl SerialOpener for Opener {
    fn ports(&self) -> Vec<String> {
        self.ports.iter().map(|(n, _, _)| (*n).to_owned()).collect()
    }
    fn open(&self, port: &str, baud: u32, _t: Duration) -> io::Result<Box<dyn SerialLink>> {
        self.opened.lock().unwrap().push((port.to_owned(), baud));
        let entry = self
            .ports
            .iter()
            .find(|(n, _, _)| *n == port)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such port"))?;
        let lines = if entry.1 == baud {
            entry.2.clone()
        } else {
            vec!["\u{fffd}\u{fffd}x".to_owned(); 5]
        };
        Ok(Box::new(ScriptedLink {
            lines: lines.into(),
        }))
    }
}

fn start(source: GnssSource, env: ReaderEnv) -> (GnssReader, Receiver<GnssEvent>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let reader = GnssReader::spawn(
        source,
        env,
        Arc::new(move |event| {
            let _ = tx.lock().unwrap().send(event);
        }),
    )
    .unwrap();
    (reader, rx)
}

fn wait_for<T>(rx: &Receiver<GnssEvent>, mut pick: impl FnMut(&GnssEvent) -> Option<T>) -> T {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline
            .checked_duration_since(std::time::Instant::now())
            .expect("event within 10 s");
        let event = rx.recv_timeout(left).expect("event within 10 s");
        if let Some(found) = pick(&event) {
            return found;
        }
    }
}

fn nmea_log() -> Vec<String> {
    vec![
        "$GNRMC,123519.00,A,4807.03800,N,01131.00000,E,0.020,,200327,,,A*67\r".to_owned(),
        "$GNGGA,123519.00,4807.03800,N,01131.00000,E,1,09,0.98,545.40,M,47.00,M,,*46\r".to_owned(),
        "$GNGGA,123520.00,4807.03800,N,01131.00000,E,1,09,0.98,545.40,M,47.00,M,,*49\r".to_owned(),
    ]
}

#[test]
fn serial_double_gives_a_fix_after_searching_baud_rates() {
    let opener = Arc::new(Opener {
        ports: vec![("COM1", 0, vec![]), ("COM7", 38_400, nmea_log())],
        opened: Mutex::default(),
    });
    let (reader, rx) = start(
        GnssSource::SerialNmea {
            port: None,
            baud: None,
        },
        env(opener.clone()),
    );
    let fix = wait_for(&rx, |e| match e {
        GnssEvent::Fix(f) => Some(f.clone()),
        _ => None,
    });
    assert!((fix.latitude_deg - 48.1173).abs() < 1e-6);
    assert!((fix.longitude_deg - 11.516_666_7).abs() < 1e-6);
    assert_eq!(fix.utc, Some("2027-03-20T12:35:19Z".parse().unwrap()));
    reader.stop();
    let opened = opener.opened.lock().unwrap().clone();
    // Baud-major: both ports at 9600 first, then 4800, ..., until 38400 on COM7.
    assert_eq!(opened.first(), Some(&("COM1".to_owned(), 9600)));
    assert_eq!(opened.last(), Some(&("COM7".to_owned(), 38_400)));
}

#[test]
fn a_silent_receiver_is_reported_and_retried() {
    let opener = Arc::new(Opener {
        ports: vec![("COM7", 9600, vec![])],
        opened: Mutex::default(),
    });
    let (reader, rx) = start(
        GnssSource::SerialNmea {
            port: Some("COM7".into()),
            baud: Some(9600),
        },
        env(opener),
    );
    let error = wait_for(&rx, |e| match e {
        GnssEvent::Error(error) => Some(error.clone()),
        _ => None,
    });
    assert!(matches!(error, GnssError::NotFound(_)), "{error:?}");
    // The supervisor keeps trying.
    wait_for(&rx, |e| matches!(e, GnssEvent::Searching).then_some(()));
    reader.stop();
}

#[test]
fn an_unopenable_port_is_a_connect_error() {
    let opener = Arc::new(Opener {
        ports: vec![],
        opened: Mutex::default(),
    });
    let (reader, rx) = start(
        GnssSource::SerialNmea {
            port: Some("COM9".into()),
            baud: Some(9600),
        },
        env(opener),
    );
    let error = wait_for(&rx, |e| match e {
        GnssEvent::Error(error) => Some(error.clone()),
        _ => None,
    });
    assert!(matches!(error, GnssError::Connect(_)), "{error:?}");
    reader.stop();
}

#[test]
fn no_fix_sentences_are_reported_as_no_fix() {
    let lines = vec![
        sentence("GPGGA,123519,,,,,0,00,99.99,,M,,M,,"),
        sentence("GPGGA,123520,,,,,0,00,99.99,,M,,M,,"),
        sentence("GPGGA,123521,,,,,0,00,99.99,,M,,M,,"),
    ];
    let opener = Arc::new(Opener {
        ports: vec![("COM7", 9600, lines)],
        opened: Mutex::default(),
    });
    // A no-fix GGA does not count as the receiver being found by the probe: the receiver is
    // still a GGA talker, so the probe accepts it.
    let (reader, rx) = start(
        GnssSource::SerialNmea {
            port: Some("COM7".into()),
            baud: Some(9600),
        },
        env(opener),
    );
    let reason = wait_for(&rx, |e| match e {
        GnssEvent::NoFix(reason) => Some(reason.clone()),
        _ => None,
    });
    assert!(reason.contains("no fix"), "{reason}");
    reader.stop();
}

/// A gpsd that sends SKY and TPV reports until told to stop; stopping closes the connection and
/// the listener, like a gpsd that was shut down.
fn fake_gpsd(
    listener: TcpListener,
    every: Duration,
) -> (std::thread::JoinHandle<String>, mpsc::Sender<()>) {
    let (stop, stopped) = mpsc::channel::<()>();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        stream
            .write_all(b"{\"class\":\"VERSION\",\"release\":\"3.25\",\"proto_major\":3}\n")
            .unwrap();
        let mut command = String::new();
        reader.read_line(&mut command).unwrap();
        stream
            .write_all(b"{\"class\":\"WATCH\",\"enable\":true,\"json\":true}\n")
            .unwrap();
        let sky = "{\"class\":\"SKY\",\"hdop\":0.8,\"satellites\":[{\"PRN\":1,\"used\":true},{\"PRN\":2,\"used\":true}]}\n";
        let tpv = "{\"class\":\"TPV\",\"mode\":3,\"time\":\"2027-03-20T12:35:19.000Z\",\"lat\":48.1173,\"lon\":11.5167,\"altMSL\":545.4}\n";
        while stopped.try_recv().is_err() {
            if stream.write_all(sky.as_bytes()).is_err()
                || stream.write_all(tpv.as_bytes()).is_err()
            {
                break;
            }
            std::thread::sleep(every);
        }
        command
    });
    (handle, stop)
}

fn gpsd_source(port: u16) -> GnssSource {
    GnssSource::GpsdTcp {
        host: "127.0.0.1".into(),
        port,
    }
}

fn no_ports() -> Arc<Opener> {
    Arc::new(Opener {
        ports: vec![],
        opened: Mutex::default(),
    })
}

#[test]
fn fake_gpsd_gives_a_fix_and_the_watch_command_is_sent() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (server, stop) = fake_gpsd(listener, Duration::from_millis(50));
    let (reader, rx) = start(gpsd_source(port), env(no_ports()));
    let fix = wait_for(&rx, |e| match e {
        GnssEvent::Fix(f) => Some(f.clone()),
        _ => None,
    });
    assert_eq!(fix.satellites, Some(2));
    assert_eq!(fix.hdop, Some(0.8));
    assert!((fix.elevation_m - 545.4).abs() < 1e-9);
    reader.stop();
    // The fake may already have ended when the reader closed the connection.
    stop.send(()).ok();
    assert_eq!(
        server.join().unwrap(),
        "?WATCH={\"enable\":true,\"json\":true}\n"
    );
}

#[test]
fn gpsd_loss_is_an_error_and_a_restart_recovers() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (server, stop) = fake_gpsd(listener, Duration::from_millis(30));
    let (reader, rx) = start(gpsd_source(port), env(no_ports()));
    wait_for(&rx, |e| matches!(e, GnssEvent::Fix(_)).then_some(()));
    // Shut the fake down: the connection closes and nothing listens any more.
    stop.send(()).unwrap();
    server.join().unwrap();
    let error = wait_for(&rx, |e| match e {
        GnssEvent::Error(error) => Some(error.clone()),
        _ => None,
    });
    assert!(
        matches!(error, GnssError::Io(_) | GnssError::Connect(_)),
        "{error:?}"
    );
    assert_ne!(error.detail(), "");
    // The same reader recovers once a gpsd listens on the port again.
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let (server, stop) = fake_gpsd(listener, Duration::from_millis(30));
    wait_for(&rx, |e| matches!(e, GnssEvent::Fix(_)).then_some(()));
    reader.stop();
    stop.send(()).unwrap();
    server.join().unwrap();
}

#[test]
fn an_empty_gpsd_host_is_invalid() {
    let opener = Arc::new(Opener {
        ports: vec![],
        opened: Mutex::default(),
    });
    let (reader, rx) = start(
        GnssSource::GpsdTcp {
            host: " ".into(),
            port: 2947,
        },
        env(opener),
    );
    let error = wait_for(&rx, |e| match e {
        GnssEvent::Error(error) => Some(error.clone()),
        _ => None,
    });
    assert!(matches!(error, GnssError::InvalidHost(_)), "{error:?}");
    assert_eq!(error.reason(), "gnss-host-invalid");
    reader.stop();
}
