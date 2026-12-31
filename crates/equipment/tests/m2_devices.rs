// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Mock driver coverage for the six M2 equipment kinds.

use std::future::ready;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, CalibratorState, CoverState, DeviceDescriptor, DeviceState, DomeCaps, DomeDriver,
    DomeStatus, FlatDeviceCaps, FlatDeviceDriver, FlatDeviceStatus, RotatorCaps, RotatorDriver,
    RotatorStatus, SafetyMonitorCaps, SafetyMonitorDriver, SafetyMonitorStatus, ShutterState,
    SwitchCaps, SwitchChannel, SwitchDriver, SwitchStatus, WeatherCaps, WeatherDriver,
    WeatherReading, WeatherSensor, WeatherStatus, WeatherUnit, spawn_dome, spawn_flat_device,
    spawn_rotator, spawn_safety_monitor, spawn_switch, spawn_weather,
};
use tokio::sync::watch;

const WAIT: Duration = Duration::from_secs(2);

fn context(kind: DeviceKind) -> ActorCtx {
    let mut ctx = ActorCtx::new(
        kind,
        DeviceDescriptor::new("mock:m2", "Mock M2", "mock", kind),
    );
    ctx.poll_interval = Duration::from_millis(5);
    ctx
}

async fn wait_for<C, S>(
    mut events: watch::Receiver<DeviceState<C, S>>,
    predicate: impl FnMut(&DeviceState<C, S>) -> bool,
) {
    tokio::time::timeout(WAIT, events.wait_for(predicate))
        .await
        .expect("actor did not publish expected state")
        .expect("actor stopped before publishing expected state");
}

struct Rotator {
    state: RotatorStatus,
    reject_halt: Arc<AtomicBool>,
    halted: Arc<AtomicUsize>,
}

impl RotatorDriver for Rotator {
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        ready(Ok(()))
    }

    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        ready(Ok(()))
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<RotatorCaps>> + Send {
        ready(Ok(RotatorCaps {
            can_move: true,
            can_move_mechanical: true,
            can_sync: true,
            can_halt: true,
            can_reverse: true,
        }))
    }

    fn status(&mut self) -> impl Future<Output = DeviceResult<RotatorStatus>> + Send {
        ready(Ok(self.state.clone()))
    }

    fn move_to(&mut self, angle_deg: f64) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.target_position_deg = Some(angle_deg);
        self.state.moving = true;
        ready(Ok(()))
    }

    fn move_mechanical(&mut self, angle_deg: f64) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.mechanical_position_deg = Some(angle_deg);
        ready(Ok(()))
    }

    fn sync(&mut self, angle_deg: f64) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.position_deg = angle_deg;
        ready(Ok(()))
    }

    fn halt(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        if self.reject_halt.load(Ordering::SeqCst) {
            return ready(Err(DeviceError::new(ErrorKind::Driver, "halt rejected")));
        }
        self.halted.fetch_add(1, Ordering::SeqCst);
        self.state.moving = false;
        ready(Ok(()))
    }

    fn set_reverse(&mut self, reversed: bool) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.reversed = Some(reversed);
        ready(Ok(()))
    }
}

#[tokio::test]
async fn rotator_sync_reverse_and_interrupts() {
    let reject_halt = Arc::new(AtomicBool::new(true));
    let halted = Arc::new(AtomicUsize::new(0));
    let handle = spawn_rotator(
        Rotator {
            state: RotatorStatus::default(),
            reject_halt: Arc::clone(&reject_halt),
            halted: Arc::clone(&halted),
        },
        context(DeviceKind::Rotator),
    );
    let token = CancellationToken::new();
    handle.connect(&token).await.unwrap();
    handle.sync(125.0).await.unwrap();
    handle.move_mechanical(90.0, &token).await.unwrap();
    handle.set_reverse(true).await.unwrap();
    let state = handle.state().status.unwrap();
    assert!((state.position_deg - 125.0).abs() < f64::EPSILON);
    assert_eq!(state.mechanical_position_deg, Some(90.0));
    assert_eq!(state.reversed, Some(true));
    assert_eq!(
        handle.move_to(360.0, &token).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );

    for explicit_halt in [true, false] {
        let moving = handle.clone();
        let ct = CancellationToken::new();
        let operation = {
            let ct = ct.clone();
            tokio::spawn(async move { moving.move_to(130.0, &ct).await })
        };
        wait_for(handle.watch(), |state| {
            state.status.as_ref().is_some_and(|status| status.moving)
        })
        .await;
        if explicit_halt {
            assert_eq!(handle.halt().await.unwrap_err().kind, ErrorKind::Driver);
            assert!(!operation.is_finished());
            reject_halt.store(false, Ordering::SeqCst);
            handle.halt().await.unwrap();
        } else {
            ct.cancel();
        }
        let error = tokio::time::timeout(WAIT, operation)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Cancelled);
        assert!(!handle.state().status.unwrap().moving);
    }
    assert_eq!(halted.load(Ordering::SeqCst), 2);
}

struct Dome {
    state: DomeStatus,
    shutter_target: Option<ShutterState>,
}

impl DomeDriver for Dome {
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        ready(Ok(()))
    }

    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        ready(Ok(()))
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<DomeCaps>> + Send {
        ready(Ok(DomeCaps {
            can_set_shutter: true,
            can_slew: true,
            can_sync: true,
            can_park: true,
            can_find_home: true,
            can_halt: false,
            ..DomeCaps::default()
        }))
    }

    fn status(&mut self) -> impl Future<Output = DeviceResult<DomeStatus>> + Send {
        let current = self.state.clone();
        if let Some(target) = self.shutter_target.take() {
            self.state.shutter = Some(target);
        }
        ready(Ok(current))
    }

    fn open_shutter(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.shutter = Some(ShutterState::Opening);
        self.shutter_target = Some(ShutterState::Open);
        ready(Ok(()))
    }

    fn close_shutter(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.shutter = Some(ShutterState::Closing);
        self.shutter_target = Some(ShutterState::Closed);
        ready(Ok(()))
    }

    fn slew_to(&mut self, azimuth_deg: f64) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.azimuth_deg = Some(azimuth_deg);
        ready(Ok(()))
    }

    fn sync(&mut self, azimuth_deg: f64) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.azimuth_deg = Some(azimuth_deg);
        ready(Ok(()))
    }

    fn park(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.at_park = Some(true);
        ready(Ok(()))
    }

    fn find_home(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.at_home = Some(true);
        ready(Ok(()))
    }
}

#[tokio::test]
async fn dome_shutter_and_azimuth_commands() {
    let handle = spawn_dome(
        Dome {
            state: DomeStatus {
                shutter: Some(ShutterState::Closed),
                ..DomeStatus::default()
            },
            shutter_target: None,
        },
        context(DeviceKind::Dome),
    );
    let token = CancellationToken::new();
    handle.connect(&token).await.unwrap();
    handle.open_shutter(&token).await.unwrap();
    assert_eq!(
        handle.state().status.unwrap().shutter,
        Some(ShutterState::Open)
    );
    handle.close_shutter(&token).await.unwrap();
    handle.slew_to(42.0, &token).await.unwrap();
    assert_eq!(handle.state().status.unwrap().azimuth_deg, Some(42.0));
    handle.sync(70.0).await.unwrap();
    handle.park(&token).await.unwrap();
    handle.find_home(&token).await.unwrap();
    assert_eq!(
        handle.halt().await.unwrap_err().kind,
        ErrorKind::NotSupported
    );
    let state = handle.state().status.unwrap();
    assert_eq!(state.shutter, Some(ShutterState::Closed));
    assert_eq!(state.azimuth_deg, Some(70.0));
    assert_eq!(state.at_park, Some(true));
    assert_eq!(state.at_home, Some(true));
}

struct Flat {
    caps: FlatDeviceCaps,
    state: FlatDeviceStatus,
}

impl FlatDeviceDriver for Flat {
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        ready(Ok(()))
    }

    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        ready(Ok(()))
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<FlatDeviceCaps>> + Send {
        ready(Ok(self.caps.clone()))
    }

    fn status(&mut self) -> impl Future<Output = DeviceResult<FlatDeviceStatus>> + Send {
        ready(Ok(self.state.clone()))
    }

    fn open_cover(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.cover = Some(CoverState::Open);
        ready(Ok(()))
    }

    fn set_light(&mut self, on: bool) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.calibrator = Some(if on {
            CalibratorState::Ready
        } else {
            CalibratorState::Off
        });
        ready(Ok(()))
    }

    fn set_brightness(&mut self, brightness: u32) -> impl Future<Output = DeviceResult<()>> + Send {
        self.state.brightness = Some(brightness);
        ready(Ok(()))
    }
}

#[tokio::test]
async fn flat_device_capabilities_are_independent() {
    let cover = spawn_flat_device(
        Flat {
            caps: FlatDeviceCaps {
                can_set_cover: true,
                ..FlatDeviceCaps::default()
            },
            state: FlatDeviceStatus {
                cover: Some(CoverState::Closed),
                ..FlatDeviceStatus::default()
            },
        },
        context(DeviceKind::FlatDevice),
    );
    let light = spawn_flat_device(
        Flat {
            caps: FlatDeviceCaps {
                can_set_light: true,
                max_brightness: Some(100),
                ..FlatDeviceCaps::default()
            },
            state: FlatDeviceStatus {
                calibrator: Some(CalibratorState::Off),
                ..FlatDeviceStatus::default()
            },
        },
        context(DeviceKind::FlatDevice),
    );
    let token = CancellationToken::new();
    cover.connect(&token).await.unwrap();
    light.connect(&token).await.unwrap();
    cover.open_cover(&token).await.unwrap();
    assert_eq!(cover.state().status.unwrap().cover, Some(CoverState::Open));
    assert_eq!(
        cover.set_light(true).await.unwrap_err().kind,
        ErrorKind::NotSupported
    );
    assert_eq!(
        light.open_cover(&token).await.unwrap_err().kind,
        ErrorKind::NotSupported
    );
    assert_eq!(
        light.set_brightness(101).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    light.set_brightness(50).await.unwrap();
    light.set_light(true).await.unwrap();
    let state = light.state().status.unwrap();
    assert_eq!(state.calibrator, Some(CalibratorState::Ready));
    assert_eq!(state.brightness, Some(50));
}

struct Switch {
    channels: Vec<SwitchChannel>,
    calls: Arc<AtomicUsize>,
}

impl SwitchDriver for Switch {
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        ready(Ok(()))
    }

    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        ready(Ok(()))
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<SwitchCaps>> + Send {
        ready(Ok(SwitchCaps))
    }

    fn status(&mut self) -> impl Future<Output = DeviceResult<SwitchStatus>> + Send {
        ready(Ok(SwitchStatus {
            channels: self.channels.clone(),
        }))
    }

    fn set_channel(
        &mut self,
        id: &str,
        value: f64,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.channels
            .iter_mut()
            .find(|channel| channel.id == id)
            .unwrap()
            .value = value;
        ready(Ok(()))
    }
}

#[tokio::test]
async fn switch_validates_channel_values_before_driver_call() {
    let hardware_calls = Arc::new(AtomicUsize::new(0));
    let channel = SwitchChannel {
        id: "heater".into(),
        name: "Dew heater".into(),
        description: "Heater output".into(),
        value: 0.0,
        min: 0.0,
        max: 100.0,
        step: Some(1.0),
        unit: Some("%".into()),
        writable: true,
    };
    let handle = spawn_switch(
        Switch {
            channels: vec![
                channel.clone(),
                SwitchChannel {
                    id: "sensor".into(),
                    writable: false,
                    ..channel
                },
            ],
            calls: Arc::clone(&hardware_calls),
        },
        context(DeviceKind::Switch),
    );
    handle.connect(&CancellationToken::new()).await.unwrap();
    for (id, value, expected) in [
        ("heater", 101.0, ErrorKind::InvalidArgument),
        ("heater", f64::NAN, ErrorKind::InvalidArgument),
        ("sensor", 40.0, ErrorKind::NotSupported),
        ("missing", 0.0, ErrorKind::NotFound),
    ] {
        assert_eq!(
            handle.set_channel(id, value).await.unwrap_err().kind,
            expected
        );
    }
    assert_eq!(hardware_calls.load(Ordering::SeqCst), 0);
    handle.set_channel("heater", 42.0).await.unwrap();
    assert_eq!(hardware_calls.load(Ordering::SeqCst), 1);
    let status = handle.state().status.unwrap();
    assert_eq!(status.channels[0].unit.as_deref(), Some("%"));
    assert!((status.channels[0].value - 42.0).abs() < f64::EPSILON);
}

struct Sensors {
    reading: Arc<AtomicU8>,
    closed: Arc<AtomicUsize>,
}

impl Sensors {
    fn raw(&self) -> DeviceResult<Option<u8>> {
        match self.reading.load(Ordering::SeqCst) {
            0 => Ok(None),
            255 => Err(DeviceError::new(ErrorKind::Driver, "read failed")),
            value => Ok(Some(value)),
        }
    }
}

impl WeatherDriver for Sensors {
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        ready(Ok(()))
    }

    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.closed.fetch_add(1, Ordering::SeqCst);
        ready(Ok(()))
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<WeatherCaps>> + Send {
        ready(Ok(WeatherCaps {
            sensors: vec![WeatherSensor::Humidity],
        }))
    }

    fn status(&mut self) -> impl Future<Output = DeviceResult<WeatherStatus>> + Send {
        ready(self.raw().map(|reading| WeatherStatus {
            readings: vec![WeatherReading::new(
                WeatherSensor::Humidity,
                reading.map(f64::from),
            )],
        }))
    }
}

impl SafetyMonitorDriver for Sensors {
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        ready(Ok(()))
    }

    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        self.closed.fetch_add(1, Ordering::SeqCst);
        ready(Ok(()))
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<SafetyMonitorCaps>> + Send {
        ready(Ok(SafetyMonitorCaps))
    }

    fn status(&mut self) -> impl Future<Output = DeviceResult<SafetyMonitorStatus>> + Send {
        ready(self.raw().map(|reading| SafetyMonitorStatus {
            safe: reading.map(|value| value == 1),
        }))
    }
}

#[tokio::test]
async fn sensor_failure_invalidates_readings_and_shutdown_disconnects() {
    let reading = Arc::new(AtomicU8::new(0));
    let closed = Arc::new(AtomicUsize::new(0));
    let sensors = || Sensors {
        reading: Arc::clone(&reading),
        closed: Arc::clone(&closed),
    };
    let mut weather_ctx = context(DeviceKind::Weather);
    let mut safety_ctx = context(DeviceKind::SafetyMonitor);
    let shutdown = CancellationToken::new();
    weather_ctx.shutdown = shutdown.clone();
    safety_ctx.shutdown = shutdown.clone();
    let weather = spawn_weather(sensors(), weather_ctx);
    let safety = spawn_safety_monitor(sensors(), safety_ctx);
    let connect = CancellationToken::new();
    weather.connect(&connect).await.unwrap();
    safety.connect(&connect).await.unwrap();
    assert_eq!(safety.state().status.unwrap().safe, None);

    reading.store(1, Ordering::SeqCst);
    wait_for(safety.watch(), |s| {
        s.status.as_ref().and_then(|s| s.safe) == Some(true)
    })
    .await;
    wait_for(weather.watch(), |s| {
        s.status.as_ref().is_some_and(|s| {
            s.readings[0]
                == WeatherReading {
                    sensor: WeatherSensor::Humidity,
                    value: Some(1.0),
                    unit: WeatherUnit::Percent,
                }
        })
    })
    .await;

    reading.store(255, Ordering::SeqCst);
    wait_for(safety.watch(), |s| {
        s.connected && s.status.is_none() && s.last_error.is_some()
    })
    .await;
    wait_for(weather.watch(), |s| {
        s.connected && s.status.is_none() && s.last_error.is_some()
    })
    .await;
    reading.store(2, Ordering::SeqCst);
    wait_for(safety.watch(), |s| {
        s.status.as_ref().and_then(|s| s.safe) == Some(false)
    })
    .await;

    shutdown.cancel();
    wait_for(weather.watch(), |s| !s.connected && s.status.is_none()).await;
    wait_for(safety.watch(), |s| !s.connected && s.status.is_none()).await;
    assert_eq!(closed.load(Ordering::SeqCst), 2);
}
