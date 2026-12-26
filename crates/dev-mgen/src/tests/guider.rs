// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The guider against the simulated MGEN-2.

use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_guiding::{
    DitherSpec, Guider, GuiderError, GuiderNotification, GuiderState, SettleSpec,
};
use serialport::{SerialPortInfo, SerialPortType, UsbPortInfo};
use tokio::sync::broadcast::Receiver;

use super::fake::{Fake, Power};
use crate::link::candidates;
use crate::mgen2::Mgen2;
use crate::{Button, DisplayImage, LedColor, MgenConfig, MgenGuider, Model, Moved};

fn config() -> MgenConfig {
    MgenConfig {
        poll_interval: Duration::from_millis(5),
        calibration_timeout: Duration::from_secs(10),
        ..MgenConfig::default()
    }
}

fn guider(fake: &Fake, config: MgenConfig) -> MgenGuider {
    let fake = fake.clone();
    MgenGuider::with_factory(Model::Mgen2, config, move || {
        let fake = fake.clone();
        Ok(Box::new(Mgen2::new(
            "COM7",
            Box::new(move || Ok(Box::new(fake.clone()))),
            |_| {},
        )))
    })
}

async fn connected(fake: &Fake) -> MgenGuider {
    let guider = guider(fake, config());
    guider.connect(&CancellationToken::new()).await.unwrap();
    guider
}

fn quick_settle() -> SettleSpec {
    SettleSpec {
        pixels: 1.5,
        time_s: 0.03,
        timeout_s: 5.0,
    }
}

fn dither(settle: SettleSpec) -> DitherSpec {
    DitherSpec {
        pixels: 5.0,
        ra_only: false,
        settle,
    }
}

async fn start(
    guider: &MgenGuider,
    force: bool,
) -> Result<ferrosky_guiding::SettleReport, GuiderError> {
    guider
        .start_guiding(force, quick_settle(), &CancellationToken::new())
        .await
}

fn drain(events: &mut Receiver<GuiderNotification>) -> Vec<GuiderNotification> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}

async fn until(what: &str, condition: impl Fn() -> bool) {
    for _ in 0..1000 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn wait_state(guider: &MgenGuider, state: GuiderState) {
    let status = guider.status();
    until(state.as_str(), || status.borrow().state == state).await;
}

#[tokio::test]
async fn connects_and_reads_the_state() {
    let fake = Fake::default();
    let guider = connected(&fake).await;
    let status = guider.status().borrow().clone();
    assert_eq!(status.state, GuiderState::Stopped);
    assert!(status.connected && !status.calibrated);
    assert!((status.pixel_scale_arcsec.unwrap() - 1.0004).abs() < 1e-3);
    assert_eq!(fake.0.lock().cbus, [] as [u8; 0]);
    guider.disconnect().await.unwrap();
    assert_eq!(guider.status().borrow().state, GuiderState::Disconnected);
    assert!(!guider.status().borrow().connected);
    // Nothing was running, so nothing was stopped.
    assert_eq!(fake.count(0xca, 0x01), 0);
    assert_eq!(guider.stop_guiding().await, Err(GuiderError::NotConnected));
}

#[tokio::test]
async fn switches_a_powered_down_mgen_on_through_the_esc_line() {
    let fake = Fake::with(|s| {
        s.power = Power::Off;
        s.has_cbus = true;
    });
    let guider = connected(&fake).await;
    assert_eq!(fake.0.lock().cbus, [0x22, 0x20]);
    assert_eq!(guider.status().borrow().state, GuiderState::Stopped);
}

#[tokio::test]
async fn a_powered_down_mgen_without_cbus_asks_for_the_user() {
    let fake = Fake::with(|s| s.power = Power::Off);
    let guider = guider(&fake, config());
    let error = guider.connect(&CancellationToken::new()).await.unwrap_err();
    assert!(
        matches!(&error, GuiderError::Timeout(m) if m.contains("press ESC")),
        "{error}"
    );
    assert_eq!(guider.status().borrow().state, GuiderState::Disconnected);
    assert!(guider.status().borrow().last_error.is_some());
}

#[tokio::test]
async fn refuses_another_device_and_boot_mode() {
    let stranger = Fake::with(|s| s.stranger = true);
    let error = guider(&stranger, config())
        .connect(&CancellationToken::new())
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("does not answer like an MGEN-2"),
        "{error}"
    );
    assert_eq!(stranger.0.lock().log, [] as [(u8, u8); 0]);

    let boot = Fake::with(|s| s.power = Power::Boot);
    let error = guider(&boot, config())
        .connect(&CancellationToken::new())
        .await
        .unwrap_err();
    assert!(
        matches!(&error, GuiderError::Unsupported(m) if m.contains("boot mode")),
        "{error}"
    );
}

#[tokio::test]
async fn starting_searches_a_star_calibrates_guides_and_settles() {
    let fake = Fake::default();
    let guider = connected(&fake).await;
    let mut events = guider.notifications();
    let report = start(&guider, false).await.unwrap();
    assert!(report.success, "{report:?}");
    assert!(report.total_frames > 0);
    let status = guider.status().borrow().clone();
    assert_eq!(status.state, GuiderState::Guiding);
    assert!(status.calibrated && !status.settling);
    // The first star is too close to the edge.
    assert_eq!(status.star.unwrap().x, 300.0);
    assert_eq!(fake.0.lock().position, [44, 1, 200, 0]);
    assert_eq!(fake.0.lock().imaging, [4, 0xe8, 0x03, 20]);
    let order: Vec<(u8, u8)> = fake
        .0
        .lock()
        .log
        .iter()
        .copied()
        .filter(|c| matches!(c, (0xca, 0x03 | 0xc1 | 0x30 | 0x3f | 0x20)))
        .collect();
    let expected = [0x03, 0xc1, 0xc1, 0x30, 0x3f, 0x20, 0x03].map(|sub| (0xca, sub));
    assert_eq!(order, expected);
    let events = drain(&mut events);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GuiderNotification::CalibrationStarted { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GuiderNotification::SettleBegin { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GuiderNotification::SettleDone(r) if r.success))
    );
    let steps = guider.steps_after(0, 1000);
    assert_ne!(steps.len(), 0);
    assert!((steps[0].ra_distance_raw - 25.0 / 256.0).abs() < 1e-9);
    assert_eq!(
        guider.steps_after(steps[0].seq, 1000).len(),
        steps.len() - 1
    );
    assert!(guider.status().borrow().rms.is_some());
    assert!(guider.latest_frame().is_none());
}

#[tokio::test]
async fn resumes_on_the_known_star_without_searching_or_calibrating() {
    let fake = Fake::with(|s| {
        s.camera = true;
        s.window = true;
        s.calibrated = true;
    });
    let guider = connected(&fake).await;
    assert!(guider.status().borrow().calibrated);
    assert!(start(&guider, false).await.unwrap().success);
    assert_eq!(fake.count(0xca, 0x30), 0);
    assert_eq!(fake.count(0xca, 0x20), 0);

    // Already guiding: nothing to send.
    let sent = fake.count(0xca, 0x03);
    assert!(start(&guider, false).await.unwrap().success);
    assert_eq!(fake.count(0xca, 0x03), sent);

    // Forced, and after clearing: stop, calibrate, start again.
    assert!(start(&guider, true).await.unwrap().success);
    assert_eq!(fake.count(0xca, 0x20), 1);
    guider.clear_calibration().await.unwrap();
    assert!(!guider.status().borrow().calibrated);
    assert!(start(&guider, false).await.unwrap().success);
    assert_eq!(fake.count(0xca, 0x20), 2);
    assert!(guider.status().borrow().calibrated);
    // The MGEN-2 reports no vectors.
    assert!(guider.calibration().is_none());
}

#[tokio::test]
async fn a_mount_that_moved_away_gets_a_new_star() {
    let fake = Fake::with(|s| {
        s.calibrated = true;
        s.window = true;
    });
    let guider = connected(&fake).await;
    let at = |arcmin| {
        Some(Moved {
            arcmin,
            tolerance_arcmin: 1.0,
        })
    };
    let ct = CancellationToken::new();
    let run = |moved| guider.start_guiding_at(false, moved, quick_settle(), &ct);
    assert!(run(at(0.5)).await.unwrap().success);
    assert_eq!(fake.count(0xca, 0x30), 0);
    // Also while it guides: the star is one of the old field.
    assert!(run(at(f64::INFINITY)).await.unwrap().success);
    assert_eq!(fake.count(0xca, 0x30), 1);
}

#[tokio::test]
async fn a_failed_calibration_is_reported() {
    let fake = Fake::with(|s| s.calibration_error = 2);
    let guider = connected(&fake).await;
    let mut events = guider.notifications();
    let error = start(&guider, false).await.unwrap_err();
    assert!(error.to_string().contains("Star has been lost"), "{error}");
    assert_eq!(guider.status().borrow().state, GuiderState::Looping);
    assert!(
        drain(&mut events)
            .iter()
            .any(|e| matches!(e, GuiderNotification::CalibrationFailed { .. }))
    );
    assert!(!fake.0.lock().guiding);
}

#[tokio::test]
async fn a_search_without_a_usable_star_fails() {
    let fake = Fake::with(|s| s.stars.clear());
    let guider = connected(&fake).await;
    let error = start(&guider, false).await.unwrap_err();
    assert!(error.to_string().contains("found no guide star"), "{error}");
    assert_eq!(fake.count(0xca, 0x20), 0);

    fake.0.lock().stars = vec![(2, 2, 10), (300, 200, 80)];
    let error = guider.auto_select_star().await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("too close to the edge or too big"),
        "{error}"
    );
    assert_eq!(fake.count(0xca, 0x3f), 0);
}

#[tokio::test]
async fn star_selection_uses_the_last_search() {
    let fake = Fake::default();
    let guider = connected(&fake).await;
    let early = guider.select_star(1.0, 1.0).await.unwrap_err();
    assert!(matches!(early, GuiderError::InvalidState(_)));
    guider.auto_select_star().await.unwrap();
    assert_eq!(guider.status().borrow().state, GuiderState::Selected);
    let chosen = guider.select_star(0.0, 0.0).await.unwrap();
    assert_eq!((chosen.star.x, chosen.star.y), (5.0, 5.0));
    assert_eq!(fake.0.lock().position, [5, 0, 5, 0]);
}

#[tokio::test]
async fn cancelling_a_calibration_tells_the_mgen() {
    let fake = Fake::with(|s| s.calibration_polls = 1_000_000);
    let guider = connected(&fake).await;
    let cancel = CancellationToken::new();
    let task = tokio::spawn({
        let (guider, cancel) = (guider.clone(), cancel.clone());
        async move { guider.start_guiding(false, quick_settle(), &cancel).await }
    });
    wait_state(&guider, GuiderState::Calibrating).await;
    assert_eq!(guider.auto_select_star().await, Err(GuiderError::Busy));
    cancel.cancel();
    assert_eq!(task.await.unwrap(), Err(GuiderError::Cancelled));
    assert_eq!(fake.count(0xca, 0x2c), 1);
    assert!(!fake.0.lock().guiding);
}

#[tokio::test]
async fn stop_ends_a_running_start() {
    let fake = Fake::with(|s| s.calibration_polls = 1_000_000);
    let guider = connected(&fake).await;
    let task = tokio::spawn({
        let guider = guider.clone();
        async move { start(&guider, false).await }
    });
    wait_state(&guider, GuiderState::Calibrating).await;
    guider.stop_guiding().await.unwrap();
    assert_eq!(task.await.unwrap(), Err(GuiderError::Cancelled));
    assert_eq!(fake.count(0xca, 0x2c), 1);
    assert_eq!(fake.count(0xca, 0x01), 1);
    assert_eq!(guider.status().borrow().state, GuiderState::Looping);
    // No guiding start follows the stop.
    assert!(!fake.0.lock().guiding);
    guider.stop_looping().await.unwrap();
    assert!(!fake.0.lock().camera);
    assert_eq!(guider.status().borrow().state, GuiderState::Stopped);
}

#[tokio::test]
async fn dither_waits_for_the_mgen_and_the_drift() {
    let fake = Fake::default();
    let guider = connected(&fake).await;
    let ct = CancellationToken::new();
    let idle = guider
        .dither(dither(quick_settle()), &ct)
        .await
        .unwrap_err();
    assert!(matches!(idle, GuiderError::InvalidState(_)), "{idle}");
    start(&guider, false).await.unwrap();

    {
        let mut state = fake.0.lock();
        state.dithering = 3;
        // Far off for a while, then back.
        state.drift = [1280, 1280, 1280, 1280, 25].into();
    }
    let report = guider.dither(dither(quick_settle()), &ct).await.unwrap();
    assert!(report.success, "{report:?}");
    assert_eq!(fake.count(0xa8, 0x01), 1);
    assert_eq!(fake.count(0xa8, 0x00), 4);

    fake.0.lock().drift = [1280].into();
    let spec = SettleSpec {
        timeout_s: 0.2,
        ..quick_settle()
    };
    let report = guider.dither(dither(spec), &ct).await.unwrap();
    assert!(!report.success);
    assert!(report.error.unwrap().contains("settle"));

    let ra_only = DitherSpec {
        ra_only: true,
        ..dither(spec)
    };
    let error = guider.dither(ra_only, &ct).await.unwrap_err();
    assert!(matches!(error, GuiderError::Unsupported(_)));
    assert!(matches!(
        guider.set_paused(true).await,
        Err(GuiderError::Unsupported(_))
    ));
}

#[tokio::test]
async fn the_monitor_follows_what_happens_on_the_mgen() {
    let fake = Fake::default();
    let guider = connected(&fake).await;
    let mut events = guider.notifications();
    // Started on the hand controller.
    fake.0.lock().guiding = true;
    wait_state(&guider, GuiderState::Guiding).await;
    until("a step", || !guider.steps_after(0, 1).is_empty()).await;
    fake.0.lock().star_seen = false;
    wait_state(&guider, GuiderState::LostLock).await;
    fake.0.lock().star_seen = true;
    wait_state(&guider, GuiderState::Guiding).await;
    fake.0.lock().guiding = false;
    wait_state(&guider, GuiderState::Looping).await;
    let events = drain(&mut events);
    let lost = events
        .iter()
        .filter(|e| matches!(e, GuiderNotification::StarLost(_)))
        .count();
    assert_eq!(lost, 1);
    assert!(
        events.iter().any(
            |e| matches!(e, GuiderNotification::Alert(a) if a.title.contains("stopped guiding"))
        )
    );
}

#[tokio::test]
async fn a_lost_link_disconnects() {
    let fake = Fake::default();
    let guider = connected(&fake).await;
    start(&guider, false).await.unwrap();
    let mut events = guider.notifications();
    fake.0.lock().unplugged = true;
    wait_state(&guider, GuiderState::Disconnected).await;
    assert!(drain(&mut events).iter().any(
        |e| matches!(e, GuiderNotification::Alert(a) if a.title.contains("lost the connection"))
    ));
    assert_eq!(start(&guider, false).await, Err(GuiderError::NotConnected));
    fake.0.lock().unplugged = false;
    guider.connect(&CancellationToken::new()).await.unwrap();
    assert!(guider.status().borrow().connected);
}

#[tokio::test]
async fn a_silent_mgen_disconnects_after_a_few_looks() {
    let fake = Fake::default();
    let guider = connected(&fake).await;
    fake.0.lock().power = Power::Off;
    wait_state(&guider, GuiderState::Disconnected).await;
    assert!(
        guider
            .status()
            .borrow()
            .last_error
            .clone()
            .unwrap()
            .contains("stopped answering")
    );
}

#[tokio::test]
async fn disconnecting_while_guiding_stops_first() {
    let fake = Fake::default();
    let guider = connected(&fake).await;
    start(&guider, false).await.unwrap();
    guider.disconnect().await.unwrap();
    assert!(!fake.0.lock().guiding);
}

#[tokio::test]
async fn disconnecting_during_a_calibration_cancels_it() {
    let fake = Fake::with(|s| s.calibration_polls = 1_000_000);
    let guider = connected(&fake).await;
    let task = tokio::spawn({
        let guider = guider.clone();
        async move { start(&guider, false).await }
    });
    wait_state(&guider, GuiderState::Calibrating).await;
    until("the calibration", || fake.0.lock().calibrating.is_some()).await;
    guider.disconnect().await.unwrap();
    assert!(fake.0.lock().calibrating.is_none());
    assert_eq!(fake.count(0xca, 0x2c), 1);
    assert!(task.await.unwrap().is_err());
    assert_eq!(guider.status().borrow().state, GuiderState::Disconnected);
}

#[tokio::test]
async fn refused_commands_are_not_repeated() {
    let fake = Fake::default();
    let guider = connected(&fake).await;
    fake.0.lock().refuse = Some(((0xca, 0xc1), 0xf0));
    let error = guider.start_looping().await.unwrap_err();
    assert!(error.to_string().contains("close the dialog"), "{error}");
    assert_eq!(fake.count(0xca, 0xc1), 1);

    // An unreadable answer: commands once, questions three times.
    fake.0.lock().refuse = Some(((0xca, 0x03), 0x77));
    fake.0.lock().calibrated = true;
    let error = start(&guider, false).await.unwrap_err();
    assert!(error.to_string().contains("0x77"), "{error}");
    assert_eq!(fake.count(0xca, 0x03), 1);
    fake.0.lock().refuse = Some(((0xca, 0x92), 0x77));
    guider.auto_select_star().await.unwrap_err();
    assert_eq!(fake.count(0xca, 0x92), 3);
}

#[tokio::test]
async fn remote_display() {
    let fake = Fake::default();
    let guider = connected(&fake).await;
    let remote = guider.remote();
    remote.press(Button::LongEsc).await.unwrap();
    let leds = remote.leds().await.unwrap();
    assert_eq!(leds.top_left.unwrap().color, LedColor::Blue);
    assert!(leds.up.is_some() && leds.right.is_some());
    assert!(leds.top_right.is_none() && leds.down.is_none() && leds.left.is_none());
    let DisplayImage::Mono {
        width,
        height,
        pixels,
    } = remote.display().await.unwrap()
    else {
        panic!("monochrome expected");
    };
    assert_eq!((width, height, pixels.len()), (128, 64, 8192));
    // Byte 0 is the first column of the first page, lowest bit on top.
    let lit: Vec<usize> = pixels
        .iter()
        .enumerate()
        .filter(|p| *p.1 != 0)
        .map(|p| p.0)
        .collect();
    assert_eq!(lit, [0, 128]);
    assert_eq!(fake.0.lock().buttons, [6]);
    assert_eq!(fake.count(0x5d, 0x0d), 8);
}

#[test]
fn ports_are_listed_by_chip_and_name() {
    let usb = |name: &str, vid, product: Option<&str>| SerialPortInfo {
        port_name: name.into(),
        port_type: SerialPortType::UsbPort(UsbPortInfo {
            vid,
            pid: 0x6001,
            serial_number: Some("A1".into()),
            manufacturer: None,
            product: product.map(Into::into),
        }),
    };
    let found = candidates(vec![
        usb("COM3", 0x0403, Some("USB Serial Port (COM3)")),
        usb("COM4", 0x1a86, Some("m-gen lookalike")),
        usb("COM5", 0x0403, Some("MGen-3 HandController")),
        usb("COM9", 0x0403, Some("Lacerta M-GEN")),
        SerialPortInfo {
            port_name: "COM1".into(),
            port_type: SerialPortType::Unknown,
        },
    ]);
    let listed: Vec<(&str, bool)> = found
        .iter()
        .map(|p| (p.port.as_str(), p.identified))
        .collect();
    assert_eq!(listed, [("COM9", true), ("COM3", false), ("COM5", false)]);
}

#[tokio::test]
async fn a_late_operation_does_not_undo_the_disconnection() {
    let guider = connected(&Fake::with(|_| {})).await;
    guider.disconnect().await.unwrap();
    guider.report_state(GuiderState::Looping);
    let status = guider.status().borrow().clone();
    assert_eq!(status.state, GuiderState::Disconnected);
    assert!(!status.connected);
}
