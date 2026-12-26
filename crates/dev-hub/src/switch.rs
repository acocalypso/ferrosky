// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MySwitch/CompositeSwitchHub.cs

//! Switch hub: the union of the channels of several switch devices.
//!
//! Channel IDs are namespaced by the 1-based member number, `<n>:<member channel id>`, and
//! names are prefixed with `S<n>`. Every member must connect, and losing one faults the hub
//! (it reports the device lost), as in N.I.N.A.

use std::sync::Arc;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    AnyHandle, DeviceProperty, SwitchCaps, SwitchChannel, SwitchDriver, SwitchStatus,
};

use crate::config::HubConfig;
use crate::members::{MemberOpener, Members};

/// Switch hub driver.
pub struct SwitchHub {
    members: Members,
}

impl SwitchHub {
    /// Hub for `config` opening members with `opener`.
    pub fn new(config: &HubConfig, opener: Arc<dyn MemberOpener>) -> Self {
        Self {
            members: Members::new(config.kind, &config.members, opener),
        }
    }
}

/// Split a hub channel ID into the 0-based member index and the member's channel ID.
fn split(id: &str) -> Option<(usize, &str)> {
    let (number, channel) = id.split_once(':')?;
    let number: usize = number.parse().ok()?;
    number.checked_sub(1).map(|index| (index, channel))
}

impl SwitchDriver for SwitchHub {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.members.connect(false).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.members.close().await;
        Ok(())
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<SwitchCaps>> + Send {
        std::future::ready(Ok(SwitchCaps))
    }

    fn status(&mut self) -> impl Future<Output = DeviceResult<SwitchStatus>> + Send {
        let mut channels = Vec::new();
        let mut result = Ok(());
        for (index, (id, handle)) in self.members.iter().enumerate() {
            let Some(status) = handle
                .and_then(AnyHandle::as_switch)
                .and_then(|switch| switch.state().status)
            else {
                result = Err(DeviceError::new(
                    ErrorKind::Disconnected,
                    format!("switch hub member {id} is no longer connected"),
                ));
                break;
            };
            let n = index + 1;
            channels.extend(status.channels.into_iter().map(|channel| SwitchChannel {
                id: format!("{n}:{}", channel.id),
                name: format!("S{n} {}", channel.name),
                ..channel
            }));
        }
        std::future::ready(result.map(|()| SwitchStatus { channels }))
    }

    async fn set_channel(&mut self, id: &str, value: f64) -> DeviceResult<()> {
        let (index, channel) = split(id)
            .ok_or_else(|| DeviceError::invalid(format!("unknown switch hub channel {id}")))?;
        let switch = self
            .members
            .get(index)
            .and_then(AnyHandle::as_switch)
            .ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::NotConnected,
                    format!("switch hub member {} is not connected", index + 1),
                )
            })?
            .clone();
        switch.set_channel(channel, value).await
    }

    fn properties(&mut self) -> impl Future<Output = DeviceResult<Vec<DeviceProperty>>> + Send {
        std::future::ready(Ok(self.members.properties(|handle| {
            let count = handle
                .as_switch()
                .and_then(|switch| switch.state().status)
                .map_or(0, |status| status.channels.len());
            format!("{count} channels")
        })))
    }
}

#[cfg(test)]
mod tests {
    use ferrosky_core::CancellationToken;
    use ferrosky_core::kind::DeviceKind;
    use ferrosky_equipment::{ActorCtx, DeviceDescriptor, SwitchHandle, spawn_switch};

    use super::*;
    use crate::members::testing::{Probes, eventually};

    fn channel(id: &str, value: f64) -> SwitchChannel {
        SwitchChannel {
            id: id.into(),
            name: id.to_uppercase(),
            description: String::new(),
            value,
            min: 0.0,
            max: 1.0,
            step: Some(1.0),
            unit: None,
            writable: true,
        }
    }

    fn spawn(hub: SwitchHub) -> SwitchHandle {
        let kind = DeviceKind::Switch;
        let mut ctx = ActorCtx::new(
            kind,
            DeviceDescriptor::new("hub:power", "Power", "hub", kind),
        );
        ctx.poll_interval = std::time::Duration::from_millis(20);
        spawn_switch(hub, ctx)
    }

    #[test]
    fn channel_ids() {
        assert_eq!(split("2:dew:a"), Some((1, "dew:a")));
        assert_eq!(split("0:x"), None);
        assert_eq!(split("x:y"), None);
        assert_eq!(split("nocolon"), None);
    }

    #[tokio::test]
    async fn union_with_namespaced_ids_and_routed_writes() {
        let probes = Probes::default();
        let a = probes.add("pdu");
        let b = probes.add("dew");
        *a.channels.lock() = vec![channel("power", 1.0)];
        *b.channels.lock() = vec![channel("power", 0.0), channel("heater", 0.0)];
        let config = HubConfig {
            id: "power".into(),
            name: "Power".into(),
            kind: DeviceKind::Switch,
            members: vec!["pdu".into(), "dew".into()],
            safety_rule: crate::SafetyRule::AllSafe,
            sensor_sources: Vec::new(),
        };
        let handle = spawn(SwitchHub::new(&config, Arc::new(probes)));
        handle.connect(&CancellationToken::new()).await.unwrap();
        let channels = handle.state().status.unwrap().channels;
        let ids: Vec<_> = channels.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["1:power", "2:power", "2:heater"]);
        assert_eq!(channels[2].name, "S2 HEATER");

        handle.set_channel("2:heater", 1.0).await.unwrap();
        assert_eq!(b.channels.lock()[1].value, 1.0);
        assert_eq!(a.channels.lock()[0].value, 1.0);
        eventually(|| {
            handle
                .state()
                .status
                .is_some_and(|s| (s.channels[2].value - 1.0).abs() < f64::EPSILON)
        })
        .await;
        assert!(handle.set_channel("3:heater", 1.0).await.is_err());
        assert!(handle.set_channel("heater", 1.0).await.is_err());

        // Losing a member faults the hub.
        *a.fail_status.lock() = true;
        eventually(|| !handle.is_connected()).await;
    }
}
