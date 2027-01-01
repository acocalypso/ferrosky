// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Cached platform probes shared by API requests.

use std::time::Duration;

use ferrosky_proto::platform::{HardwareMetricsDto, SerialPortsDto, SystemMetricsDto};
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;

use crate::{serial_ports, system_metrics};

/// Latest values from independent background system and serial probes.
#[derive(Clone, Debug)]
pub struct PlatformProbes {
    metrics: watch::Receiver<SystemMetricsDto>,
    hardware: watch::Receiver<Option<HardwareMetricsDto>>,
    serial_ports: watch::Receiver<SerialPortsDto>,
}

impl PlatformProbes {
    /// Start the supported probes on Tokio's blocking pool until the core shuts down.
    #[must_use]
    pub fn start(stop: &CancellationToken) -> Self {
        let metrics = if system_metrics::SUPPORTED {
            probe(
                Duration::from_secs(2),
                stop.clone(),
                system_metrics::sampler(),
            )
        } else {
            watch::channel(SystemMetricsDto::default()).1
        };
        let hardware = if system_metrics::SUPPORTED {
            probe(
                Duration::from_secs(30),
                stop.clone(),
                system_metrics::sample_hardware,
            )
        } else {
            watch::channel(None).1
        };
        let serial_ports = if serial_ports::SUPPORTED {
            probe(Duration::from_secs(15), stop.clone(), serial_ports::sample)
        } else {
            watch::channel(SerialPortsDto::default()).1
        };
        Self {
            metrics,
            hardware,
            serial_ports,
        }
    }

    /// Read the latest metrics without querying the operating system. `images` is the folder of
    /// saved images.
    #[must_use]
    pub fn metrics(&self, images: &ferrosky_imaging::PictureFolder) -> SystemMetricsDto {
        let hardware = self.hardware.borrow().clone();
        SystemMetricsDto {
            images: system_metrics::storage_of(images, hardware.as_ref()),
            hardware,
            ..self.metrics.borrow().clone()
        }
    }

    /// Read the latest serial interfaces without enumerating devices.
    #[must_use]
    pub fn serial_ports(&self) -> SerialPortsDto {
        self.serial_ports.borrow().clone()
    }
}

fn probe<T, F>(period: Duration, stop: CancellationToken, mut collect: F) -> watch::Receiver<T>
where
    T: Default + Send + Sync + 'static,
    F: FnMut() -> T + Send + 'static,
{
    let (tx, rx) = watch::channel(T::default());
    tokio::spawn(async move {
        let mut ticks = interval(period);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => return,
                () = tx.closed() => return,
                _ = ticks.tick() => {}
            }
            let sampling = tokio::task::spawn_blocking(move || {
                let sample = collect();
                (sample, collect)
            });
            let result = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                () = tx.closed() => return,
                result = sampling => result,
            };
            match result {
                Ok((sample, collector)) => {
                    tx.send_replace(sample);
                    collect = collector;
                }
                Err(error) => {
                    tracing::warn!(%error, "platform probe stopped");
                    return;
                }
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn probe_samples_off_executor_and_stops_on_cancellation() {
        let stop = CancellationToken::new();
        let executor = std::thread::current().id();
        let mut rx = probe(Duration::from_secs(60), stop.clone(), move || {
            assert_ne!(std::thread::current().id(), executor);
            17
        });
        assert_eq!(*rx.borrow(), 0);
        rx.changed().await.unwrap();
        assert_eq!(*rx.borrow_and_update(), 17);
        stop.cancel();
        assert!(rx.changed().await.is_err());
    }
}
