// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Provider exposing the hubs configured in the active profile as ordinary devices.

use std::sync::Arc;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_safety_monitor, spawn_switch,
    spawn_weather,
};
use futures::future::BoxFuture;

use crate::BACKEND;
use crate::config::HubConfig;
use crate::members::MemberOpener;
use crate::safety::SafetyHub;
use crate::switch::SwitchHub;
use crate::weather::WeatherHub;

type ConfigFn = Arc<dyn Fn() -> Vec<HubConfig> + Send + Sync>;

/// Safety, switch and weather hubs. A hub is a normal device of its kind (`hub:<id>`), so
/// the sequencer's safety and weather instructions work with it unchanged.
pub struct HubProvider {
    config: ConfigFn,
    opener: Arc<dyn MemberOpener>,
}

impl HubProvider {
    /// Provider reading hub definitions from `config` and opening members with `opener`.
    pub fn new(
        config: impl Fn() -> Vec<HubConfig> + Send + Sync + 'static,
        opener: Arc<dyn MemberOpener>,
    ) -> Self {
        Self {
            config: Arc::new(config),
            opener,
        }
    }

    fn find(&self, id: &str) -> Option<HubConfig> {
        (self.config)()
            .into_iter()
            .find(|hub| hub.device_id() == id)
    }
}

fn descriptor(hub: &HubConfig) -> DeviceDescriptor {
    let mut d = DeviceDescriptor::new(hub.device_id(), hub.name.clone(), BACKEND, hub.kind);
    d.description = format!("Hub of {}", hub.members.join(", "));
    d.driver_info = "Ferrosky device hub".into();
    d.driver_version = env!("CARGO_PKG_VERSION").into();
    d
}

impl DeviceProvider for HubProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        let items = (self.config)()
            .iter()
            .filter(|hub| hub.kind == kind)
            .map(descriptor)
            .collect();
        Box::pin(std::future::ready(Ok(items)))
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let hub = self
                .find(&ctx.descriptor.id)
                .filter(|hub| hub.kind == ctx.kind)
                .ok_or_else(|| {
                    DeviceError::new(
                        ErrorKind::NotFound,
                        format!("hub {} is not configured", ctx.descriptor.id),
                    )
                })?;
            hub.validate()?;
            let opener = self.opener.clone();
            Ok(match hub.kind {
                DeviceKind::SafetyMonitor => {
                    spawn_safety_monitor(SafetyHub::new(&hub, opener), ctx).into()
                }
                DeviceKind::Switch => spawn_switch(SwitchHub::new(&hub, opener), ctx).into(),
                DeviceKind::Weather => spawn_weather(WeatherHub::new(&hub, opener), ctx).into(),
                _ => return Err(DeviceError::not_supported("hubs of this device kind")),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use ferrosky_core::CancellationToken;
    use ferrosky_equipment::{DeviceManager, ManagerConfig};

    use super::*;
    use crate::config::SafetyRule;
    use crate::members::ManagerMembers;
    use crate::members::testing::Probes;

    fn hubs() -> Vec<HubConfig> {
        vec![HubConfig {
            id: "roof".into(),
            name: "Roof safety".into(),
            kind: DeviceKind::SafetyMonitor,
            members: vec!["test:a".into()],
            safety_rule: SafetyRule::AllSafe,
            sensor_sources: Vec::new(),
        }]
    }

    #[tokio::test]
    async fn lists_hubs_by_kind() {
        let provider = HubProvider::new(hubs, Arc::new(Probes::default()));
        let found = provider.discover(DeviceKind::SafetyMonitor).await.unwrap();
        assert_eq!(found[0].id, "hub:roof");
        assert_eq!(found[0].name, "Roof safety");
        assert_eq!(
            provider.discover(DeviceKind::Weather).await.unwrap().len(),
            0
        );
    }

    /// A provider for the members, registered with the manager like any backend.
    struct TestBackend(Probes);

    impl DeviceProvider for TestBackend {
        fn backend(&self) -> &'static str {
            "test"
        }
        fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
            let items = vec![DeviceDescriptor::new("test:a", "A", "test", kind)];
            Box::pin(std::future::ready(Ok(items)))
        }
        fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
            let probe = self.0.0.lock().get(&ctx.descriptor.id).cloned();
            Box::pin(async move {
                let probe = probe.ok_or_else(|| DeviceError::invalid("no probe"))?;
                Ok(spawn_safety_monitor(probe, ctx).into())
            })
        }
    }

    #[tokio::test]
    async fn hub_members_open_through_the_manager() {
        let probes = Probes::default();
        *probes.add("test:a").safe.lock() = Some(true);
        let manager = Arc::new(DeviceManager::new(ManagerConfig::default()));
        manager.register_provider(Arc::new(TestBackend(probes)));
        manager.register_provider(Arc::new(HubProvider::new(
            hubs,
            Arc::new(ManagerMembers(Arc::downgrade(&manager))),
        )));
        let ct = CancellationToken::new();
        manager.rescan(DeviceKind::SafetyMonitor).await.unwrap();
        let hub = manager
            .connect(DeviceKind::SafetyMonitor, Some("hub:roof"), &ct)
            .await
            .unwrap();
        let monitor = hub.as_safety_monitor().unwrap();
        assert_eq!(monitor.state().status.unwrap().safe, Some(true));
        // Closing the hub releases its member for direct use.
        manager.disconnect(DeviceKind::SafetyMonitor).await.unwrap();
        let direct = manager
            .connect(DeviceKind::SafetyMonitor, Some("test:a"), &ct)
            .await
            .unwrap();
        assert!(direct.is_connected());
        manager.disconnect(DeviceKind::SafetyMonitor).await.unwrap();
    }
}
