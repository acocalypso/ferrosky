// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bounded DNS-SD scan for the desktop daemon picker.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use mdns_sd::{ResolvedService, ScopedIp, ServiceDaemon, ServiceEvent};

use super::{MdnsAdvertisement, SERVICE_TYPE};

const SCAN_TIME: Duration = Duration::from_secs(2);
const MAX_RESULTS: usize = 64;

/// One endpoint from a local Ferrosky DNS-SD advertisement.
pub struct DiscoveredDaemon {
    /// Advertised instance name for display.
    pub name: String,
    /// HTTP or HTTPS address using the resolved IP and API port.
    pub address: String,
}

/// Collect local Ferrosky advertisements for two seconds and release the browser sockets.
///
/// # Errors
/// The DNS-SD browser could not be started or shut down.
pub async fn browse_daemons() -> anyhow::Result<Vec<DiscoveredDaemon>> {
    tokio::task::spawn_blocking(scan)
        .await
        .context("local discovery task stopped")?
}

fn scan() -> anyhow::Result<Vec<DiscoveredDaemon>> {
    let daemon = ServiceDaemon::new()?;
    let receiver = daemon.browse(SERVICE_TYPE);
    let guard = MdnsAdvertisement {
        daemon: Some(daemon),
    };
    let receiver = receiver?;
    let deadline = Instant::now() + SCAN_TIME;
    let mut resolved = BTreeMap::<(String, String), DiscoveredDaemon>::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let Ok(event) = receiver.recv_timeout(remaining) else {
            break;
        };
        match event {
            ServiceEvent::ServiceResolved(service) => {
                let full_name = service.get_fullname();
                resolved.retain(|(instance, _), _| instance != full_name);
                for endpoint in candidates(&service).take(MAX_RESULTS - resolved.len()) {
                    resolved.insert((full_name.to_owned(), endpoint.address.clone()), endpoint);
                }
            }
            ServiceEvent::ServiceRemoved(_, full_name) => {
                resolved.retain(|(instance, _), _| *instance != full_name);
            }
            _ => {}
        }
    }
    guard.shutdown_blocking()?;
    Ok(resolved.into_values().collect())
}

fn candidates(service: &ResolvedService) -> impl Iterator<Item = DiscoveredDaemon> + '_ {
    let port = service.get_port();
    let tls = service.get_property_val_str("tls") == Some("true");
    let scheme = if tls { "https" } else { "http" };
    let name = service
        .get_property_val_str("instance")
        .unwrap_or("Ferrosky");
    service
        .get_addresses()
        .iter()
        .map(ScopedIp::to_ip_addr)
        .filter(move |ip| port != 0 && routable(*ip))
        .map(move |ip| DiscoveredDaemon {
            name: name
                .chars()
                .filter(|ch| !ch.is_control())
                .take(32)
                .collect(),
            address: format!("{scheme}://{}", SocketAddr::new(ip, port)),
        })
}

fn routable(ip: IpAddr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    match ip {
        IpAddr::V4(ip) => !ip.is_broadcast(),
        // URLs accepted by the HTTP client cannot carry an IPv6 scope identifier.
        IpAddr::V6(ip) => !ip.is_unicast_link_local(),
    }
}
