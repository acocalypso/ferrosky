// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A connected GNSS service that receives a report every 100 ms leaves the process nearly idle.
//! This is the only test of the binary, so the process CPU time is the service's.

use ferrosky_app::Event;
use ferrosky_app::gnss::GnssService;
use ferrosky_core::bus::EventBus;
use ferrosky_core::clock::{Clock, SystemClock};
use ferrosky_gnss::ReaderEnv;
use ferrosky_profile::ProfileStore;
use ferrosky_profile::settings::GnssSourceKind;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio_util::sync::CancellationToken;

fn cpu_ms() -> u64 {
    let pid = Pid::from_u32(std::process::id());
    let mut system = System::new().expect("process table");
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_cpu(),
    );
    system
        .process(pid)
        .map_or(0, sysinfo::Process::accumulated_cpu_time)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_idle_service_uses_almost_no_cpu() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut command = String::new();
        let _ = BufReader::new(stream.try_clone().unwrap()).read_line(&mut command);
        let tpv = "{\"class\":\"TPV\",\"mode\":3,\"lat\":48.1,\"lon\":11.5,\"altMSL\":500.0}\n";
        while stopped.try_recv().is_err() && stream.write_all(tpv.as_bytes()).is_ok() {
            std::thread::sleep(Duration::from_millis(100));
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let profiles = Arc::new(ProfileStore::open(dir.path(), clock.clone()).unwrap());
    let bus = EventBus::<Event>::new(64, clock.clone());
    let shutdown = CancellationToken::new();
    let service = GnssService::start(
        &profiles,
        &bus,
        clock,
        ReaderEnv::system(),
        shutdown.clone(),
    );
    let id = profiles.active().id;
    profiles
        .update_settings(id, |settings| {
            settings.gnss.source = GnssSourceKind::Gpsd;
            settings.gnss.gpsd_host = "127.0.0.1".into();
            settings.gnss.gpsd_port = port;
        })
        .unwrap();
    assert!(
        service.wait_for_fix(Duration::from_secs(5)).await.is_some(),
        "no fix"
    );

    // Let start-up work settle, then measure two idle seconds.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = cpu_ms();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let used = cpu_ms().saturating_sub(before);
    eprintln!("idle CPU: {used} ms in 2 s");
    assert!(
        used < 100,
        "{used} ms of CPU in 2 s of idling (limit 100 ms = 5 %)"
    );

    shutdown.cancel();
    let _ = stop.send(());
    server.join().unwrap();
}
