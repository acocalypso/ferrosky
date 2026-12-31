// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! USB inventory probe and vendor driver discovery.

pub(crate) mod candidates;

use std::{sync::Arc, time::Duration};

use ferrosky_core::{CancellationToken, bus::Emitter};
use ferrosky_proto::usb::UsbDeviceDto;
use tokio::{
    sync::watch,
    time::{MissedTickBehavior, interval},
};

use crate::sdk::SdkConfig;

/// Time between two scans. One takes about 9 ms on Windows, so shorter pauses show in the idle load.
const SCAN_EVERY: Duration = Duration::from_secs(2);

pub(crate) struct UsbInventory(watch::Receiver<Vec<UsbDeviceDto>>);

impl UsbInventory {
    pub(crate) fn start(config: SdkConfig, stop: CancellationToken, events: Emitter<()>) -> Self {
        Self(monitor(stop, events, move || {
            ferrosky_usb::scan().map(|attached| candidates::map(attached, &config))
        }))
    }

    pub(crate) fn devices(&self) -> Vec<UsbDeviceDto> {
        self.0.borrow().clone()
    }
}

fn monitor(
    stop: CancellationToken,
    events: Emitter<()>,
    sample: impl Fn() -> std::io::Result<Vec<UsbDeviceDto>> + Send + Sync + 'static,
) -> watch::Receiver<Vec<UsbDeviceDto>> {
    let (tx, rx) = watch::channel(Vec::new());
    let sample = Arc::new(sample);
    tokio::spawn(async move {
        let mut ticks = interval(SCAN_EVERY);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut failed = false;
        // The first successful scan fills the cache; it describes what was already attached at
        // startup, so it is not announced as a change.
        let mut seeded = false;
        loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => break,
                () = tx.closed() => break,
                _ = ticks.tick() => {}
            }
            let take_sample = sample.clone();
            let snapshot = tokio::select! {
                biased;
                () = stop.cancelled() => break,
                () = tx.closed() => break,
                snapshot = tokio::task::spawn_blocking(move || take_sample()) => snapshot,
            };
            match snapshot {
                Ok(Ok(items)) => {
                    failed = false;
                    let changed = tx.send_if_modified(|current| {
                        if *current == items {
                            return false;
                        }
                        *current = items;
                        true
                    });
                    if changed && seeded {
                        events.emit(());
                    }
                    seeded = true;
                }
                Ok(Err(error)) => {
                    if !failed {
                        tracing::debug!(%error, "USB inventory scan unavailable");
                    }
                    failed = true;
                }
                Err(error) => {
                    tracing::warn!(%error, "USB inventory probe stopped");
                    break;
                }
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::time::timeout;

    fn camera() -> UsbDeviceDto {
        UsbDeviceDto {
            id: "camera".to_owned(),
            vendor_id: 0x03c3,
            product_id: 0,
            manufacturer: None,
            product: Some("ASI camera".to_owned()),
            serial_number: None,
            candidates: Vec::new(),
        }
    }

    #[tokio::test]
    async fn devices_attached_at_startup_are_not_announced_as_a_change() {
        let stop = CancellationToken::new();
        let (notify, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (sampled, mut samples) = tokio::sync::mpsc::unbounded_channel();
        let inventory = monitor(
            stop.clone(),
            Emitter::from_fn(move |()| {
                let _ = notify.send(());
            }),
            move || {
                let _ = sampled.send(());
                Ok(vec![camera()])
            },
        );
        let deadline = SCAN_EVERY * 3;
        // Two scans: the startup scan and one unchanged rescan.
        for _ in 0..2 {
            assert_eq!(timeout(deadline, samples.recv()).await.unwrap(), Some(()));
        }
        assert_eq!(inventory.borrow().len(), 1);
        assert!(
            events.try_recv().is_err(),
            "startup inventory must not emit usbChanged"
        );
        stop.cancel();
    }

    #[tokio::test]
    async fn attaching_and_removing_a_camera_invalidates_the_cached_inventory() {
        let stop = CancellationToken::new();
        let detected = Arc::new(AtomicBool::new(false));
        let (notify, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (sampled, mut samples) = tokio::sync::mpsc::unbounded_channel();
        let mut inventory = monitor(
            stop.clone(),
            Emitter::from_fn(move |()| {
                let _ = notify.send(());
            }),
            {
                let detected = detected.clone();
                move || {
                    let items = if detected.load(Ordering::Relaxed) {
                        vec![camera()]
                    } else {
                        Vec::new()
                    };
                    let _ = sampled.send(());
                    Ok(items)
                }
            },
        );
        let deadline = SCAN_EVERY * 3;
        assert_eq!(timeout(deadline, samples.recv()).await.unwrap(), Some(()));
        detected.store(true, Ordering::Relaxed);
        assert_eq!(timeout(deadline, events.recv()).await.unwrap(), Some(()));
        assert_eq!(inventory.borrow_and_update().len(), 1);
        detected.store(false, Ordering::Relaxed);
        assert_eq!(timeout(deadline, events.recv()).await.unwrap(), Some(()));
        assert_eq!(*inventory.borrow_and_update(), []);
        stop.cancel();
        assert!(inventory.changed().await.is_err());
    }
}
