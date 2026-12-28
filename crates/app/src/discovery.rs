// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Optional local network advertisement for a listening daemon instance.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyhow::Context as _;
use ferrosky_proto::{API_VERSION, InstanceRole};
use mdns_sd::{DaemonStatus, IfKind, IfPredicate, ServiceDaemon, ServiceInfo};

use crate::InstanceIdentity;

mod browse;
pub use browse::{DiscoveredDaemon, browse_daemons};

/// Fully qualified DNS Service Discovery type published by Ferrosky.
pub const SERVICE_TYPE: &str = "_ferrosky._tcp.local.";
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(750);

/// Runs the advertisement until the HTTP server stops.
pub struct MdnsAdvertisement {
    daemon: Option<ServiceDaemon>,
}

impl MdnsAdvertisement {
    /// Advertise the instance and its group role using its actual bound addresses and port.
    ///
    /// Returns `None` if the HTTP server only listens on loopback.
    ///
    /// # Errors
    ///
    /// Returns an error if the discovery daemon cannot start or accept the registration.
    pub async fn start(
        instance: &InstanceIdentity,
        role: InstanceRole,
        listeners: Vec<SocketAddr>,
        tls: bool,
    ) -> anyhow::Result<Option<Self>> {
        let Some(service) = service_info(instance, role, listeners, tls)? else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || {
            let daemon = ServiceDaemon::new()?;
            if let Err(error) = daemon.register(service) {
                let _ = daemon.shutdown();
                return Err(error.into());
            }
            Ok(Some(Self {
                daemon: Some(daemon),
            }))
        })
        .await
        .context("starting mDNS advertisement")?
    }

    /// Withdraw the announcement and wait for the publisher to release its sockets.
    ///
    /// # Errors
    ///
    /// Returns an error if the publisher cannot be stopped or fails to respond.
    pub async fn shutdown(self) -> anyhow::Result<()> {
        tokio::task::spawn_blocking(move || self.shutdown_blocking())
            .await
            .context("stopping mDNS advertisement")?
    }

    fn shutdown_blocking(mut self) -> anyhow::Result<()> {
        if let Some(daemon) = self.daemon.as_ref() {
            // The discovery daemon sends goodbye packets for every registration on exit.
            let status = daemon.shutdown()?.recv_timeout(SHUTDOWN_TIMEOUT)?;
            anyhow::ensure!(status == DaemonStatus::Shutdown, "mDNS did not shut down");
            self.daemon = None;
        }
        Ok(())
    }
}

impl Drop for MdnsAdvertisement {
    fn drop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            // The queue operation is nonblocking, including when a serving task is cancelled.
            let _ = daemon.shutdown();
        }
    }
}

fn service_info(
    instance: &InstanceIdentity,
    role: InstanceRole,
    mut listeners: Vec<SocketAddr>,
    tls: bool,
) -> mdns_sd::Result<Option<ServiceInfo>> {
    listeners.retain(|addr| !addr.ip().is_loopback() && addr.port() != 0);
    let Some(port) = listeners.first().map(SocketAddr::port) else {
        return Ok(None);
    };
    // A single SRV record can name only one port. Normal daemon binds share the same port.
    listeners.retain(|addr| addr.port() == port);
    let id = instance.id.simple().to_string();
    let short_id = &id[16..];
    let name = format!("Ferrosky {} {short_id}", instance.name);
    let host = format!("ferrosky-{id}.local.");
    let id = instance.id.to_string();
    let computer = computer_name()
        .filter(|name| name.len() <= 200)
        .unwrap_or_default();
    let properties = [
        ("instance", instance.name.as_str()),
        ("computer", computer.as_str()),
        ("id", id.as_str()),
        ("apiVersion", API_VERSION),
        ("tls", if tls { "true" } else { "false" }),
        ("role", role.as_str()),
    ];
    let mut service =
        ServiceInfo::new(SERVICE_TYPE, &name, &host, (), port, &properties[..])?.enable_addr_auto();
    // Let DNS-SD track IP changes, while limiting addresses to reachable API listeners.
    service.set_interfaces(vec![IfKind::Predicate(IfPredicate::new(
        move |interface| interface_allowed(&listeners, interface.ip()),
    ))]);
    Ok(Some(service))
}

/// What people call this computer, without a network domain. The system is asked because a
/// service has no `HOSTNAME` in its environment.
#[must_use]
pub fn computer_name() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| sysinfo::System::host_name().ok())
        .and_then(|name| short_name(&name))
}

fn short_name(name: &str) -> Option<String> {
    let short = name.trim().split('.').next().unwrap_or_default();
    (!short.is_empty()).then(|| short.to_owned())
}

fn interface_allowed(listeners: &[SocketAddr], ip: IpAddr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && listeners.iter().any(|addr| {
            addr.ip() == ip || (addr.ip().is_unspecified() && addr.is_ipv4() == ip.is_ipv4())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn instance(name: &str, id: u128) -> InstanceIdentity {
        InstanceIdentity {
            name: name.to_owned(),
            id: Uuid::from_u128(id),
            port: 0,
        }
    }

    #[test]
    fn the_computer_has_a_short_name() {
        assert_eq!(short_name("nuc.fritz.box\n").as_deref(), Some("nuc"));
        assert_eq!(short_name("observatory").as_deref(), Some("observatory"));
        assert_eq!(short_name(" "), None);
        // Asked from the system itself, as for a service without `HOSTNAME`.
        assert!(sysinfo::System::host_name().is_ok_and(|name| short_name(&name).is_some()));
        assert!(computer_name().is_some());
    }

    #[test]
    fn service_metadata_distinguishes_named_instances_and_uses_bound_port() {
        let a = instance("rig-a", 1);
        let b = instance("rig-b", 2);
        let a_service = service_info(
            &a,
            InstanceRole::Leader,
            vec!["0.0.0.0:8123".parse().unwrap()],
            true,
        )
        .unwrap()
        .unwrap();
        let b_service = service_info(
            &b,
            InstanceRole::Standalone,
            vec!["0.0.0.0:8124".parse().unwrap()],
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(a_service.get_type(), SERVICE_TYPE);
        assert_ne!(a_service.get_fullname(), b_service.get_fullname());
        assert_ne!(a_service.get_hostname(), b_service.get_hostname());
        assert_eq!(a_service.get_port(), 8123);
        assert_eq!(b_service.get_port(), 8124);
        assert_eq!(a_service.get_property_val_str("instance"), Some("rig-a"));
        assert_eq!(b_service.get_property_val_str("instance"), Some("rig-b"));
        assert_eq!(
            a_service.get_property_val_str("id"),
            Some(a.id.to_string().as_str())
        );
        assert_eq!(a_service.get_property_val_str("tls"), Some("true"));
        assert_eq!(b_service.get_property_val_str("tls"), Some("false"));
        assert_eq!(a_service.get_property_val_str("role"), Some("leader"));
        assert_eq!(b_service.get_property_val_str("role"), Some("standalone"));
        let c_service = service_info(
            &instance("rig-c", 4),
            InstanceRole::Follower,
            vec!["0.0.0.0:8125".parse().unwrap()],
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(c_service.get_property_val_str("role"), Some("follower"));
        assert_eq!(
            a_service.get_property_val_str("apiVersion"),
            Some(API_VERSION)
        );
    }

    #[test]
    fn does_not_advertise_loopback_or_unbound_interfaces() {
        let instance = instance("loopback", 3);
        let loopback = ["127.0.0.1:7420", "[::1]:7420"].map(|s| s.parse().unwrap());
        assert!(
            service_info(
                &instance,
                InstanceRole::Standalone,
                loopback.to_vec(),
                false
            )
            .unwrap()
            .is_none()
        );
        let listeners = ["0.0.0.0:7420", "[2001:db8::42]:7420"].map(|s| s.parse().unwrap());
        assert!(!interface_allowed(&listeners, "127.0.0.1".parse().unwrap()));
        assert!(interface_allowed(&listeners, "192.0.2.42".parse().unwrap()));
        assert!(interface_allowed(
            &listeners,
            "2001:db8::42".parse().unwrap()
        ));
        assert!(!interface_allowed(
            &listeners,
            "2001:db8::43".parse().unwrap()
        ));
    }
}
