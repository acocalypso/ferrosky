// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyCamera/EDCamera.cs

//! The async front of one camera.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraCaps, CameraDriver, CameraStatus, DeviceProperty, DeviceThread, ExposureRequest,
    PropertyType, RangeCaps,
};
use futures::FutureExt as _;

use crate::ffi::Api;
use crate::hub::{Hub, Sensor};
use crate::session::{Session, Timing};
use crate::tables;

/// Bit depth of the RAW files before the first one was read.
const USUAL_BIT_DEPTH: u8 = 14;
/// Upper limit reported for bulb, which has none of its own.
const LONGEST_BULB_S: f64 = 86_400.0;
/// Between two looks whether the image of an aborted exposure has come.
const SETTLE_POLL: Duration = Duration::from_millis(20);
const MIRROR_DELAY: &str = "mirrorLockupDelay";
const LONGEST_MIRROR_DELAY_S: f64 = 30.0;

/// Driver of one Canon camera.
pub(crate) struct Camera {
    pub(crate) thread: Arc<DeviceThread<Hub>>,
    pub(crate) token: u64,
    pub(crate) identity: String,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) timing: Timing,
    /// Stops a running transfer.
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) exposure_min_s: f64,
    pub(crate) mirror_delay: Duration,
}

/// Runs a job on the library's thread. A library that hangs gives an error.
pub(crate) async fn call<R: Send + 'static>(
    thread: &DeviceThread<Hub>,
    limit: Duration,
    job: impl FnOnce(&mut Hub) -> DeviceResult<R> + Send + 'static,
) -> DeviceResult<R> {
    tokio::time::timeout(limit, thread.call(job))
        .await
        .unwrap_or_else(|_| {
            Err(DeviceError::new(
                ErrorKind::Timeout,
                "the Canon library does not answer; unplug the camera and connect it again",
            ))
        })
}

impl Camera {
    pub(crate) fn new(
        thread: Arc<DeviceThread<Hub>>,
        token: u64,
        identity: String,
        clock: Arc<dyn Clock>,
        timing: Timing,
    ) -> Self {
        Self {
            thread,
            token,
            identity,
            clock,
            timing,
            cancel: Arc::default(),
            exposure_min_s: 0.0,
            mirror_delay: Duration::ZERO,
        }
    }

    async fn call<R: Send + 'static>(
        &self,
        limit: Duration,
        job: impl FnOnce(&mut Hub) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        call(&self.thread, limit, job).await
    }

    async fn with<R: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn Api, &mut Session, &mut HashMap<String, Sensor>) -> DeviceResult<R>
        + Send
        + 'static,
    ) -> DeviceResult<R> {
        let token = self.token;
        self.call(self.timing.call, move |hub| hub.with(token, f))
            .await
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        let token = self.token;
        // One poll sends the job to the library's thread; the reply is not awaited.
        let _ = self
            .thread
            .call(move |hub| {
                hub.close(token);
                Ok(())
            })
            .now_or_never();
    }
}

fn capabilities(session: &Session, sensor: Option<Sensor>, iso: Option<i32>) -> CameraCaps {
    let known = tables::sensor(&session.model);
    let (width, height) = sensor
        .map(|sensor| (sensor.width, sensor.height))
        .or_else(|| known.map(|(width, height, _)| (width, height)))
        .unwrap_or_else(|| {
            tracing::warn!(
                model = session.model,
                "sensor size unknown until the first image was read"
            );
            (0, 0)
        });
    let isos = session.iso_values();
    let gain = match (isos.first(), isos.last()) {
        (Some(&min), Some(&max)) => RangeCaps {
            can_set: true,
            min,
            max,
            default: iso.unwrap_or(min),
            presets: isos.iter().map(ToString::to_string).collect(),
        },
        _ => RangeCaps::default(),
    };
    CameraCaps {
        width,
        height,
        pixel_size_um: known.map_or(0.0, |(.., pixel)| pixel),
        bit_depth: sensor.map_or(USUAL_BIT_DEPTH, |sensor| sensor.bit_depth),
        sensor_type: sensor.map_or(SensorType::Rggb, |sensor| sensor.layout),
        has_shutter: true,
        gain,
        exposure_min_s: session.exposure_min_s(),
        exposure_max_s: LONGEST_BULB_S,
        ..CameraCaps::default()
    }
}

impl CameraDriver for Camera {
    async fn connect(&mut self) -> DeviceResult<()> {
        let (token, identity) = (self.token, self.identity.clone());
        let (clock, mirror_delay) = (self.clock.clone(), self.mirror_delay);
        self.call(self.timing.call, move |hub| {
            hub.connect(token, &identity, clock, mirror_delay)
        })
        .await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.cancel.store(true, Ordering::Relaxed);
        let token = self.token;
        self.call(self.timing.call, move |hub| {
            hub.close(token);
            Ok(())
        })
        .await
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        let caps = self
            .with(|api, session, sensors| {
                let sensor = sensors.get(&session.model).copied();
                let iso = session.readings(api)?.iso;
                Ok(capabilities(session, sensor, iso))
            })
            .await?;
        self.exposure_min_s = caps.exposure_min_s;
        Ok(caps)
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        let readings = self.with(|api, session, _| session.readings(api)).await?;
        Ok(CameraStatus {
            gain: readings.iso,
            battery_pct: readings.battery_pct,
            binning: 1,
            ..CameraStatus::default()
        })
    }

    async fn start_exposure(&mut self, request: &ExposureRequest) -> DeviceResult<()> {
        if request.subframe.is_some() {
            return Err(DeviceError::not_supported("a sub-frame on this camera"));
        }
        self.abort_exposure().await?;
        // The image of an aborted exposure must not be taken for the new one.
        while !self.with(|_, session, _| Ok(session.is_settled())).await? {
            tokio::time::sleep(SETTLE_POLL).await;
        }
        let duration = request.at_least(self.exposure_min_s).duration;
        self.cancel.store(false, Ordering::Relaxed);
        self.with(move |api, session, _| session.start(api, duration))
            .await
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        self.with(|_, session, _| session.image_ready()).await
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let (token, pool, cancel) = (self.token, pool.clone(), self.cancel.clone());
        let limit = self.timing.transfer + self.timing.call;
        self.call(limit, move |hub| {
            hub.with(token, |api, session, sensors| {
                let decoded = session.download(api, &pool, &cancel)?;
                sensors.insert(
                    session.model.clone(),
                    Sensor {
                        width: decoded.frame.width,
                        height: decoded.frame.height,
                        bit_depth: decoded.frame.bit_depth,
                        layout: decoded.frame.sensor_type,
                    },
                );
                Ok(decoded.frame)
            })
        })
        .await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        // Set before queuing: a transfer occupies the thread until it sees this.
        self.cancel.store(true, Ordering::Relaxed);
        self.with(|api, session, _| session.abort(api)).await
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.with(move |api, session, _| session.set_iso(api, gain))
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        let delay = self.mirror_delay.as_secs_f64();
        self.with(move |api, session, _| {
            let battery = session.readings(api)?.battery_pct;
            Ok(properties(session, battery, delay))
        })
        .await
    }

    async fn set_properties(
        &mut self,
        values: serde_json::Map<String, serde_json::Value>,
    ) -> DeviceResult<()> {
        let mut delay = self.mirror_delay;
        for (name, value) in values {
            if name != MIRROR_DELAY {
                return Err(DeviceError::invalid(format!(
                    "the property {name} cannot be written"
                )));
            }
            delay = value
                .as_f64()
                .filter(|seconds| (0.0..=LONGEST_MIRROR_DELAY_S).contains(seconds))
                .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
                .ok_or_else(|| {
                    DeviceError::invalid("the mirror lock-up delay must be 0 to 30 seconds")
                })?;
        }
        self.with(move |_, session, _| {
            session.mirror_delay = delay;
            Ok(())
        })
        .await?;
        self.mirror_delay = delay;
        Ok(())
    }
}

fn properties(session: &Session, battery: Option<f64>, mirror_delay_s: f64) -> Vec<DeviceProperty> {
    let mut properties = vec![read_only(
        "imageFormat",
        "Image format",
        PropertyType::String,
        session.format.clone().into(),
        None,
    )];
    if let Some(level) = battery {
        properties.push(read_only(
            "batteryLevel",
            "Battery level",
            PropertyType::Number,
            level.into(),
            Some("%"),
        ));
    }
    properties.push(read_only(
        "serialNumber",
        "Serial number",
        PropertyType::String,
        session.identity.clone().into(),
        None,
    ));
    if let Some(firmware) = &session.firmware {
        properties.push(read_only(
            "firmwareVersion",
            "Firmware version",
            PropertyType::String,
            firmware.clone().into(),
            None,
        ));
    }
    if let Some(level) = session.black_level {
        properties.push(read_only(
            "blackLevel",
            "Black level of the last image",
            PropertyType::Integer,
            level.into(),
            Some("ADU"),
        ));
    }
    properties.push(DeviceProperty {
        writable: true,
        min: Some(0.0),
        max: Some(LONGEST_MIRROR_DELAY_S),
        ..read_only(
            MIRROR_DELAY,
            "Mirror lock-up delay",
            PropertyType::Number,
            mirror_delay_s.into(),
            Some("s"),
        )
    });
    properties
}

fn read_only(
    name: &str,
    label: &str,
    ty: PropertyType,
    value: serde_json::Value,
    unit: Option<&str>,
) -> DeviceProperty {
    DeviceProperty {
        name: name.into(),
        label: label.into(),
        ty,
        value,
        writable: false,
        min: None,
        max: None,
        step: None,
        choices: None,
        unit: unit.map(Into::into),
    }
}
