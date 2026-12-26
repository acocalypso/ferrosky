// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/Hubs/EquipmentHub.cs

//! Member devices of a hub: opening, the connection session and per-member status.

use std::sync::{Arc, Weak};

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    AnyHandle, DeviceManager, DeviceProperty, DisconnectReason, PropertyType,
};
use futures::future::BoxFuture;

/// A connected member device. Dropping it closes the device.
pub struct Member {
    /// Handle of the connected device.
    pub handle: AnyHandle,
    /// Kept alive while the member is in use (for example the manager's detached device).
    pub keep: Option<Box<dyn Send + Sync>>,
}

/// Opens member devices. The daemon uses [`ManagerMembers`]; tests open drivers directly.
pub trait MemberOpener: Send + Sync + 'static {
    /// Open and connect device `id` of `kind`.
    fn open(
        &self,
        kind: DeviceKind,
        id: String,
        ct: CancellationToken,
    ) -> BoxFuture<'static, DeviceResult<Member>>;
}

/// Opens members through the device manager, outside its slots, with discovery and
/// hardware claims as for any other device.
pub struct ManagerMembers(pub Weak<DeviceManager>);

impl MemberOpener for ManagerMembers {
    fn open(
        &self,
        kind: DeviceKind,
        id: String,
        ct: CancellationToken,
    ) -> BoxFuture<'static, DeviceResult<Member>> {
        let manager = self.0.upgrade();
        Box::pin(async move {
            let manager = manager.ok_or_else(|| {
                DeviceError::new(ErrorKind::Disconnected, "the device manager has stopped")
            })?;
            let device = manager.open_detached(kind, &id, &ct).await?;
            Ok(Member {
                handle: device.handle().clone(),
                keep: Some(Box::new(device)),
            })
        })
    }
}

struct Slot {
    id: String,
    member: Option<Member>,
    error: Option<String>,
}

/// The members of one hub and their connection session.
pub(crate) struct Members {
    kind: DeviceKind,
    opener: Arc<dyn MemberOpener>,
    slots: Vec<Slot>,
    session: Option<CancellationToken>,
}

impl Members {
    pub(crate) fn new(kind: DeviceKind, ids: &[String], opener: Arc<dyn MemberOpener>) -> Self {
        Self {
            kind,
            opener,
            slots: ids
                .iter()
                .map(|id| Slot {
                    id: id.clone(),
                    member: None,
                    error: None,
                })
                .collect(),
            session: None,
        }
    }

    /// Open every member in parallel. Without `partial`, one failure fails the connect and
    /// closes the others; with it, at least one member must connect.
    pub(crate) async fn connect(&mut self, partial: bool) -> DeviceResult<()> {
        self.close().await;
        let session = CancellationToken::new();
        let opened = futures::future::join_all(self.slots.iter().map(|slot| {
            self.opener
                .open(self.kind, slot.id.clone(), session.child_token())
        }))
        .await;
        let mut failures = Vec::new();
        for (slot, result) in self.slots.iter_mut().zip(opened) {
            match result {
                Ok(member) => {
                    slot.member = Some(member);
                    slot.error = None;
                }
                Err(error) => {
                    failures.push(format!("{}: {}", slot.id, error.message));
                    slot.error = Some(error.message);
                }
            }
        }
        self.session = Some(session);
        let connected = self.slots.iter().filter(|s| s.member.is_some()).count();
        if (!partial && !failures.is_empty()) || connected == 0 {
            self.close().await;
            return Err(DeviceError::new(
                ErrorKind::Driver,
                format!("hub members failed to connect: {}", failures.join("; ")),
            ));
        }
        Ok(())
    }

    /// Disconnect and drop every member.
    pub(crate) async fn close(&mut self) {
        if let Some(session) = self.session.take() {
            session.cancel();
        }
        let members: Vec<_> = self
            .slots
            .iter_mut()
            .filter_map(|slot| slot.member.take())
            .collect();
        futures::future::join_all(members.iter().map(|member| async {
            if let Err(error) = member.handle.disconnect(DisconnectReason::User).await {
                tracing::debug!(device = %member.handle.descriptor().id, %error, "hub member disconnect failed");
            }
        }))
        .await;
    }

    /// Members in configuration order: ID and handle while open and connected.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, Option<&AnyHandle>)> {
        self.slots.iter().map(|slot| {
            let handle = slot
                .member
                .as_ref()
                .map(|member| &member.handle)
                .filter(|handle| handle.is_alive() && handle.is_connected());
            (slot.id.as_str(), handle)
        })
    }

    /// Handle of member `index` (0-based) if it is connected.
    pub(crate) fn get(&self, index: usize) -> Option<&AnyHandle> {
        self.iter().nth(index).and_then(|(_, handle)| handle)
    }

    /// Read-only properties describing each member, with `describe` for connected ones.
    pub(crate) fn properties(
        &self,
        describe: impl Fn(&AnyHandle) -> String,
    ) -> Vec<DeviceProperty> {
        self.slots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let handle = slot
                    .member
                    .as_ref()
                    .map(|member| &member.handle)
                    .filter(|handle| handle.is_alive() && handle.is_connected());
                let value = match (handle, &slot.error) {
                    (Some(handle), _) => describe(handle),
                    (None, Some(error)) => format!("not connected: {error}"),
                    (None, None) => "not connected".to_owned(),
                };
                DeviceProperty {
                    name: format!("member{}", i + 1),
                    label: format!("S{} {}", i + 1, slot.id),
                    ty: PropertyType::String,
                    value: value.into(),
                    writable: false,
                    min: None,
                    max: None,
                    step: None,
                    choices: None,
                    unit: None,
                }
            })
            .collect()
    }
}

#[cfg(test)]
#[allow(
    clippy::unused_async_trait_impl,
    clippy::type_complexity,
    reason = "test doubles"
)]
pub(crate) mod testing {
    //! In-process member devices for hub tests.

    use std::collections::HashMap;

    use ferrosky_equipment::{
        ActorCtx, DeviceDescriptor, SafetyMonitorCaps, SafetyMonitorDriver, SafetyMonitorStatus,
        SwitchCaps, SwitchChannel, SwitchDriver, SwitchStatus, WeatherCaps, WeatherDriver,
        WeatherReading, WeatherSensor, WeatherStatus, spawn_safety_monitor, spawn_switch,
        spawn_weather,
    };
    use parking_lot::Mutex;

    use super::*;

    /// Shared, mutable state of a test member.
    #[derive(Clone, Default)]
    pub(crate) struct Probe {
        pub(crate) safe: Arc<Mutex<Option<bool>>>,
        pub(crate) readings: Arc<Mutex<Vec<(WeatherSensor, Option<f64>)>>>,
        pub(crate) channels: Arc<Mutex<Vec<SwitchChannel>>>,
        pub(crate) fail_status: Arc<Mutex<bool>>,
    }

    impl Probe {
        fn check(&self) -> DeviceResult<()> {
            if *self.fail_status.lock() {
                Err(DeviceError::new(ErrorKind::Disconnected, "unplugged"))
            } else {
                Ok(())
            }
        }
    }

    impl SafetyMonitorDriver for Probe {
        async fn connect(&mut self) -> DeviceResult<()> {
            Ok(())
        }
        async fn disconnect(&mut self) -> DeviceResult<()> {
            Ok(())
        }
        async fn capabilities(&mut self) -> DeviceResult<SafetyMonitorCaps> {
            Ok(SafetyMonitorCaps)
        }
        async fn status(&mut self) -> DeviceResult<SafetyMonitorStatus> {
            self.check()?;
            Ok(SafetyMonitorStatus {
                safe: *self.safe.lock(),
            })
        }
    }

    impl WeatherDriver for Probe {
        async fn connect(&mut self) -> DeviceResult<()> {
            Ok(())
        }
        async fn disconnect(&mut self) -> DeviceResult<()> {
            Ok(())
        }
        async fn capabilities(&mut self) -> DeviceResult<WeatherCaps> {
            Ok(WeatherCaps {
                sensors: self.readings.lock().iter().map(|(s, _)| *s).collect(),
            })
        }
        async fn status(&mut self) -> DeviceResult<WeatherStatus> {
            self.check()?;
            Ok(WeatherStatus {
                readings: self
                    .readings
                    .lock()
                    .iter()
                    .map(|(s, v)| WeatherReading::new(*s, *v))
                    .collect(),
            })
        }
    }

    impl SwitchDriver for Probe {
        async fn connect(&mut self) -> DeviceResult<()> {
            Ok(())
        }
        async fn disconnect(&mut self) -> DeviceResult<()> {
            Ok(())
        }
        async fn capabilities(&mut self) -> DeviceResult<SwitchCaps> {
            Ok(SwitchCaps)
        }
        async fn status(&mut self) -> DeviceResult<SwitchStatus> {
            self.check()?;
            Ok(SwitchStatus {
                channels: self.channels.lock().clone(),
            })
        }
        async fn set_channel(&mut self, id: &str, value: f64) -> DeviceResult<()> {
            let mut channels = self.channels.lock();
            let channel = channels
                .iter_mut()
                .find(|c| c.id == id)
                .ok_or_else(|| DeviceError::invalid("unknown channel"))?;
            channel.value = value;
            Ok(())
        }
    }

    /// Opens probes by ID; unknown IDs fail.
    #[derive(Clone, Default)]
    pub(crate) struct Probes(pub(crate) Arc<Mutex<HashMap<String, Probe>>>);

    impl Probes {
        pub(crate) fn add(&self, id: &str) -> Probe {
            let probe = Probe::default();
            self.0.lock().insert(id.to_owned(), probe.clone());
            probe
        }
    }

    impl MemberOpener for Probes {
        fn open(
            &self,
            kind: DeviceKind,
            id: String,
            ct: CancellationToken,
        ) -> BoxFuture<'static, DeviceResult<Member>> {
            let probe = self.0.lock().get(&id).cloned();
            Box::pin(async move {
                let probe = probe.ok_or_else(|| {
                    DeviceError::new(ErrorKind::NotFound, format!("device {id} not found"))
                })?;
                let mut ctx = ActorCtx::new(kind, DeviceDescriptor::new(&id, &id, "test", kind));
                ctx.poll_interval = std::time::Duration::from_millis(20);
                let handle: AnyHandle = match kind {
                    DeviceKind::SafetyMonitor => spawn_safety_monitor(probe, ctx).into(),
                    DeviceKind::Weather => spawn_weather(probe, ctx).into(),
                    _ => spawn_switch(probe, ctx).into(),
                };
                handle.connect(&ct).await?;
                Ok(Member { handle, keep: None })
            })
        }
    }

    /// Wait until `f` holds, polling every 10 ms for up to 2 s.
    pub(crate) async fn eventually(f: impl Fn() -> bool) {
        for _ in 0..200 {
            if f() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(f(), "condition not reached");
    }
}
