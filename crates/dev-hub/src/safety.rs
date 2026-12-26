// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MySafetyMonitor/SafetyMonitorHub.cs

//! Safety hub: one safe/unsafe indication from several safety monitors.
//!
//! Every member must connect. A member that is disconnected, lost or has no reading counts
//! as unsafe; the hub itself stays connected so "trigger on unsafe" fires. With
//! [`SafetyRule::AllSafe`] (the default, as in N.I.N.A.) every member must be safe; with
//! [`SafetyRule::AtLeast`] a quorum suffices.

use std::sync::Arc;

use ferrosky_core::error::DeviceResult;
use ferrosky_equipment::{
    AnyHandle, DeviceProperty, SafetyMonitorCaps, SafetyMonitorDriver, SafetyMonitorStatus,
};

use crate::config::{HubConfig, SafetyRule};
use crate::members::{MemberOpener, Members};

/// Safety hub driver.
pub struct SafetyHub {
    members: Members,
    rule: SafetyRule,
}

impl SafetyHub {
    /// Hub for `config` opening members with `opener`.
    pub fn new(config: &HubConfig, opener: Arc<dyn MemberOpener>) -> Self {
        Self {
            members: Members::new(config.kind, &config.members, opener),
            rule: config.safety_rule,
        }
    }
}

fn member_safe(handle: &AnyHandle) -> Option<bool> {
    handle
        .as_safety_monitor()
        .and_then(|monitor| monitor.state().status)
        .and_then(|status| status.safe)
}

impl SafetyMonitorDriver for SafetyHub {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.members.connect(false).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.members.close().await;
        Ok(())
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<SafetyMonitorCaps>> + Send {
        std::future::ready(Ok(SafetyMonitorCaps))
    }

    fn status(&mut self) -> impl Future<Output = DeviceResult<SafetyMonitorStatus>> + Send {
        let total = self.members.iter().count();
        let safe = self
            .members
            .iter()
            .filter(|(_, handle)| handle.and_then(member_safe) == Some(true))
            .count();
        let safe = match self.rule {
            SafetyRule::AllSafe => safe == total,
            SafetyRule::AtLeast(count) => safe >= count,
        };
        std::future::ready(Ok(SafetyMonitorStatus { safe: Some(safe) }))
    }

    fn properties(&mut self) -> impl Future<Output = DeviceResult<Vec<DeviceProperty>>> + Send {
        std::future::ready(Ok(self.members.properties(|handle| {
            match member_safe(handle) {
                Some(true) => "safe",
                Some(false) => "unsafe",
                None => "no reading",
            }
            .to_owned()
        })))
    }
}

#[cfg(test)]
mod tests {
    use ferrosky_core::CancellationToken;
    use ferrosky_core::kind::DeviceKind;
    use ferrosky_equipment::{ActorCtx, DeviceDescriptor, spawn_safety_monitor};

    use super::*;
    use crate::members::testing::{Probes, eventually};

    fn config(rule: SafetyRule) -> HubConfig {
        HubConfig {
            id: "roof".into(),
            name: "Roof".into(),
            kind: DeviceKind::SafetyMonitor,
            members: vec!["a".into(), "b".into(), "c".into()],
            safety_rule: rule,
            sensor_sources: Vec::new(),
        }
    }

    fn spawn(hub: SafetyHub) -> ferrosky_equipment::SafetyMonitorHandle {
        let kind = DeviceKind::SafetyMonitor;
        let mut ctx = ActorCtx::new(kind, DeviceDescriptor::new("hub:roof", "Roof", "hub", kind));
        ctx.poll_interval = std::time::Duration::from_millis(20);
        spawn_safety_monitor(hub, ctx)
    }

    fn hub_safe(handle: &ferrosky_equipment::SafetyMonitorHandle) -> Option<bool> {
        handle.state().status.and_then(|s| s.safe)
    }

    #[tokio::test]
    async fn unsafe_when_any_member_is_unsafe_or_lost() {
        let probes = Probes::default();
        let [a, b, c] = ["a", "b", "c"].map(|id| probes.add(id));
        for probe in [&a, &b, &c] {
            *probe.safe.lock() = Some(true);
        }
        let handle = spawn(SafetyHub::new(
            &config(SafetyRule::AllSafe),
            Arc::new(probes),
        ));
        handle.connect(&CancellationToken::new()).await.unwrap();
        eventually(|| hub_safe(&handle) == Some(true)).await;

        *b.safe.lock() = Some(false);
        eventually(|| hub_safe(&handle) == Some(false)).await;
        *b.safe.lock() = Some(true);
        eventually(|| hub_safe(&handle) == Some(true)).await;
        // No reading is unsafe.
        *c.safe.lock() = None;
        eventually(|| hub_safe(&handle) == Some(false)).await;
        *c.safe.lock() = Some(true);
        eventually(|| hub_safe(&handle) == Some(true)).await;
        // A lost member is unsafe and the hub stays connected.
        *a.fail_status.lock() = true;
        eventually(|| hub_safe(&handle) == Some(false)).await;
        assert!(handle.is_connected());
        let props = handle.properties().await.unwrap();
        assert!(
            props[0]
                .value
                .as_str()
                .unwrap()
                .starts_with("not connected")
        );
        assert_eq!(props[1].value, "safe");
    }

    #[tokio::test]
    async fn quorum_rule() {
        let probes = Probes::default();
        let [a, b, c] = ["a", "b", "c"].map(|id| probes.add(id));
        *a.safe.lock() = Some(true);
        *b.safe.lock() = Some(true);
        *c.safe.lock() = Some(false);
        let handle = spawn(SafetyHub::new(
            &config(SafetyRule::AtLeast(2)),
            Arc::new(probes),
        ));
        handle.connect(&CancellationToken::new()).await.unwrap();
        eventually(|| hub_safe(&handle) == Some(true)).await;
        *b.safe.lock() = Some(false);
        eventually(|| hub_safe(&handle) == Some(false)).await;
    }

    #[tokio::test]
    async fn every_member_must_connect() {
        let probes = Probes::default();
        probes.add("a");
        probes.add("b");
        let handle = spawn(SafetyHub::new(
            &config(SafetyRule::AllSafe),
            Arc::new(probes),
        ));
        let error = handle.connect(&CancellationToken::new()).await.unwrap_err();
        assert!(
            error.message.contains("c: device c not found"),
            "{}",
            error.message
        );
        assert!(!handle.is_connected());
    }
}
