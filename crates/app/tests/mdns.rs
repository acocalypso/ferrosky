// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Network smoke test for independent mDNS registrations and graceful withdrawal.

use std::{
    collections::HashMap,
    net::{Ipv4Addr, TcpListener},
    time::{Duration, Instant},
};

use ferrosky_app::{
    InstanceIdentity,
    discovery::{MdnsAdvertisement, SERVICE_TYPE},
};
use ferrosky_proto::API_VERSION;
use mdns_sd::{DaemonStatus, ServiceDaemon, ServiceEvent};
use uuid::Uuid;

#[test]
#[ignore = "requires an active multicast-capable network interface"]
fn discover_and_withdraw_two_instances() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let browser = ServiceDaemon::new().unwrap();
    let events = browser.browse(SERVICE_TYPE).unwrap();
    let mut expected = HashMap::new();
    let mut publishers = Vec::new();
    for (name, tls) in [("test-rig-a", true), ("test-rig-b", false)] {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let instance = InstanceIdentity {
            name: name.to_owned(),
            id: Uuid::now_v7(),
            port: addr.port(),
        };
        let advertisement = runtime
            .block_on(MdnsAdvertisement::start(
                &instance,
                ferrosky_proto::InstanceRole::Standalone,
                vec![addr],
                tls,
            ))
            .unwrap()
            .unwrap();
        let id = instance.id.to_string();
        expected.insert(
            id.clone(),
            (name, addr.port(), if tls { "true" } else { "false" }),
        );
        publishers.push((id, listener, advertisement));
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut published = HashMap::new();
    while !expected.is_empty() {
        let event = events
            .recv_deadline(deadline)
            .expect("receive DNS-SD advertisement");
        if let ServiceEvent::ServiceResolved(service) = event
            && let Some(id) = service.get_property_val_str("id")
            && let Some((name, port, tls)) = expected.remove(id)
        {
            assert_eq!(service.port, port);
            assert_eq!(service.get_property_val_str("instance"), Some(name));
            assert_eq!(service.get_property_val_str("tls"), Some(tls));
            assert_eq!(service.get_property_val_str("role"), Some("standalone"));
            assert_eq!(
                service.get_property_val_str("apiVersion"),
                Some(API_VERSION)
            );
            assert!(
                published
                    .insert(service.fullname.to_ascii_lowercase(), id.to_owned())
                    .is_none(),
                "instances must advertise separate service names"
            );
        }
    }

    for (id, _listener, advertisement) in publishers {
        runtime.block_on(advertisement.shutdown()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let event = events
                .recv_deadline(deadline)
                .expect("receive DNS-SD goodbye");
            if let ServiceEvent::ServiceRemoved(_, name) = event
                && let Some(removed) = published.remove(&name.to_ascii_lowercase())
            {
                assert_eq!(
                    removed, id,
                    "only the instance being shut down should leave"
                );
                break;
            }
        }
    }
    assert!(published.is_empty());
    let status = browser
        .shutdown()
        .unwrap()
        .recv_timeout(Duration::from_secs(1))
        .unwrap();
    assert_eq!(status, DaemonStatus::Shutdown);
}
