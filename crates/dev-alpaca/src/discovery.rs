// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Alpaca discovery over IPv4 UDP.

use ferrosky_core::error::{DeviceError, DeviceResult};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;

/// Standard Alpaca discovery port.
pub const PORT: u16 = 32227;

/// Standard IPv4 broadcast destination.
pub const BROADCAST: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::BROADCAST, PORT);

/// Loopback destination for servers on this host.
///
/// Windows does not deliver a limited broadcast to a responder that only listens on the
/// loopback interface (the ASCOM `OmniSim` default), so the scan also asks `127.0.0.1` directly,
/// as the ASCOM reference discovery client does. Replies for the same device through both paths
/// are merged by the device's unique ID.
pub const LOOPBACK: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, PORT);

/// Destinations every standard scan has: the network of the default interface and this host.
pub const STANDARD: [SocketAddrV4; 2] = [BROADCAST, LOOPBACK];

/// Destinations of the standard scan: [`STANDARD`] and the broadcast address of every network
/// this computer is in.
///
/// Windows sends a limited broadcast through one interface only, the one with the lowest metric.
/// On a computer with a VPN or virtual machines that is often not the home network.
pub async fn destinations() -> Vec<SocketAddrV4> {
    let interfaces = tokio::task::spawn_blocking(if_addrs::get_if_addrs)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let networks: BTreeSet<_> = interfaces
        .into_iter()
        .filter_map(|interface| match interface.addr {
            if_addrs::IfAddr::V4(v4) => directed_broadcast(v4.ip, v4.netmask),
            if_addrs::IfAddr::V6(_) => None,
        })
        .map(|ip| SocketAddrV4::new(ip, PORT))
        .collect();
    STANDARD.into_iter().chain(networks).collect()
}

/// The broadcast address of a network, if it has one.
fn directed_broadcast(ip: Ipv4Addr, netmask: Ipv4Addr) -> Option<Ipv4Addr> {
    let host = !netmask.to_bits();
    // Networks of one or two addresses (point-to-point links) have no broadcast address.
    (!ip.is_loopback() && !ip.is_unspecified() && host > 1 && host != u32::MAX)
        .then(|| Ipv4Addr::from_bits(ip.to_bits() | host))
}

const QUERY: &[u8] = b"alpacadiscovery1";

#[derive(Deserialize)]
struct Reply {
    #[serde(rename = "AlpacaPort")]
    port: u16,
}

/// Listen on `bind_ip` and query the given discovery addresses for Alpaca HTTP servers.
///
/// Use [`destinations`] for the standard local network scan. The query is sent again after half
/// of `window`, because Wi-Fi loses broadcasts easily. Results contain the reply's source
/// address and advertised HTTP port. Duplicate or malformed datagrams are discarded.
pub async fn discover_ipv4(
    bind_ip: Ipv4Addr,
    destinations: &[SocketAddrV4],
    window: Duration,
    cancel: &CancellationToken,
) -> DeviceResult<Vec<SocketAddr>> {
    let socket = UdpSocket::bind(SocketAddrV4::new(bind_ip, 0)).await?;
    socket.set_broadcast(true)?;
    let start = Instant::now();
    ask(&socket, destinations, cancel).await?;

    let mut servers = BTreeSet::new();
    let mut buffer = [0; 1024];
    let deadline = start + window;
    let mut again = Some(start + window / 2);
    while Instant::now() < deadline {
        let received = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(DeviceError::cancelled()),
            result = timeout_at(again.unwrap_or(deadline), socket.recv_from(&mut buffer)) => result,
        };
        let Ok(read) = received else {
            if again.take().is_none() {
                break;
            }
            // The first query went out, so a failure now does not end the scan.
            let _ = ask(&socket, destinations, cancel).await;
            continue;
        };
        let (len, mut addr) = match read {
            Ok(read) => read,
            // Windows reports a destination without a listener (usually this host) as an error
            // of the next receive. The other servers still answer.
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => continue,
            Err(error) => return Err(error.into()),
        };
        if let Ok(reply) = serde_json::from_slice::<Reply>(&buffer[..len])
            && reply.port != 0
        {
            addr.set_port(reply.port);
            servers.insert(addr);
        }
    }
    Ok(servers.into_iter().collect())
}

/// Send the query to every destination. Fails only when none of them could be reached.
async fn ask(
    socket: &UdpSocket,
    destinations: &[SocketAddrV4],
    cancel: &CancellationToken,
) -> DeviceResult<()> {
    let mut asked = 0;
    let mut unreachable = None;
    for address in destinations {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(DeviceError::cancelled()),
            sent = socket.send_to(QUERY, address) => match sent {
                Ok(_) => asked += 1,
                // Without a network this host can still answer, and the other way round.
                Err(error) => unreachable = Some(error),
            }
        }
    }
    match unreachable.filter(|_| asked == 0) {
        Some(error) => Err(error.into()),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn standard_scan_also_asks_this_host() {
        assert!(STANDARD.contains(&BROADCAST));
        assert!(STANDARD.contains(&LOOPBACK));
        assert_eq!(LOOPBACK.ip(), &Ipv4Addr::LOCALHOST);
    }

    use super::*;

    #[test]
    fn every_network_has_its_broadcast_address() {
        let of = |ip: [u8; 4], mask: [u8; 4]| directed_broadcast(ip.into(), mask.into());
        assert_eq!(
            of([192, 168, 1, 31], [255, 255, 255, 0]),
            Some([192, 168, 1, 255].into())
        );
        assert_eq!(
            of([172, 19, 48, 1], [255, 255, 240, 0]),
            Some([172, 19, 63, 255].into())
        );
        assert_eq!(of([100, 64, 0, 1], [255, 255, 255, 255]), None);
        assert_eq!(of([10, 0, 0, 1], [255, 255, 255, 254]), None);
        assert_eq!(of([127, 0, 0, 1], [255, 0, 0, 0]), None);
    }

    #[tokio::test]
    async fn a_lost_query_is_repeated() {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let SocketAddr::V4(address) = server.local_addr().unwrap() else {
            panic!("expected IPv4")
        };
        let respond = tokio::spawn(async move {
            let mut buffer = [0; 32];
            server.recv_from(&mut buffer).await.unwrap();
            let (_, peer) = server.recv_from(&mut buffer).await.unwrap();
            server
                .send_to(br#"{"AlpacaPort":32323}"#, peer)
                .await
                .unwrap();
        });
        let found = discover_ipv4(
            Ipv4Addr::LOCALHOST,
            &[address],
            Duration::from_millis(600),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        respond.await.unwrap();
        assert_eq!(found.len(), 1);
    }

    #[tokio::test]
    async fn discovers_the_advertised_http_port_and_deduplicates_replies() {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let SocketAddr::V4(address) = server.local_addr().unwrap() else {
            panic!("expected IPv4")
        };
        let respond = tokio::spawn(async move {
            let mut buffer = [0; 32];
            let (len, peer) = server.recv_from(&mut buffer).await.unwrap();
            assert_eq!(&buffer[..len], QUERY);
            for response in [
                br#"{"AlpacaPort":0}"#.as_slice(),
                b"invalid",
                br#"{"AlpacaPort":32323}"#,
                br#"{"AlpacaPort":32323}"#,
            ] {
                server.send_to(response, peer).await.unwrap();
            }
        });
        let result = discover_ipv4(
            Ipv4Addr::LOCALHOST,
            &[address],
            Duration::from_millis(150),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        respond.await.unwrap();
        assert_eq!(result, [SocketAddr::from((Ipv4Addr::LOCALHOST, 32323))]);
    }

    #[tokio::test]
    async fn a_destination_without_a_listener_does_not_end_the_scan() {
        let free = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let SocketAddr::V4(nobody) = free.local_addr().unwrap() else {
            panic!("expected IPv4")
        };
        drop(free);
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let SocketAddr::V4(address) = server.local_addr().unwrap() else {
            panic!("expected IPv4")
        };
        let respond = tokio::spawn(async move {
            let mut buffer = [0; 32];
            let (_, peer) = server.recv_from(&mut buffer).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            server
                .send_to(br#"{"AlpacaPort":32323}"#, peer)
                .await
                .unwrap();
        });
        let result = discover_ipv4(
            Ipv4Addr::LOCALHOST,
            &[nobody, address],
            Duration::from_millis(400),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        respond.await.unwrap();
        assert_eq!(result.len(), 1);
    }

    #[tokio::test]
    async fn cancelled_discovery_returns_cancelled() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let error = discover_ipv4(
            Ipv4Addr::LOCALHOST,
            &[BROADCAST],
            Duration::from_secs(5),
            &cancel,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind, ferrosky_core::error::ErrorKind::Cancelled);
    }
}
