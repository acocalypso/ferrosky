// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `Origin` check for the MCP endpoint.
//!
//! A browser page can send requests to a daemon on the local network (DNS rebinding, cross-site
//! requests). The MCP endpoint therefore refuses an `Origin` that does not belong to this
//! machine or the local network. Requests without an `Origin` header (agent clients, scripts)
//! are not browsers and pass.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Reason id of a refused origin.
pub const ORIGIN_REASON: &str = "mcp-origin-not-allowed";

/// Split `scheme://host[:port]` into the lower-case host, without brackets. `null` and other
/// shapes give `None`.
fn origin_host(origin: &str) -> Option<String> {
    let rest = origin.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next()?
    } else {
        authority.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

fn private_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private() || ip.is_link_local()
}

fn private_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    ip.is_loopback()
        // fc00::/7 unique local, fe80::/10 link local
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80
        || ip.to_ipv4_mapped().is_some_and(private_v4)
}

/// May a request from `origin` reach the endpoint?
///
/// Allowed: loopback and private addresses, `localhost`, `*.local`, `own_hostnames` (this
/// machine's name, with or without `.local`) and the `configured` origins (full origins such as
/// `https://planner.example.org`, compared after lower-casing and without a trailing slash, or
/// bare host names).
#[must_use]
pub fn origin_allowed(origin: &str, own_hostnames: &[String], configured: &[String]) -> bool {
    let normalized = origin.trim().trim_end_matches('/').to_ascii_lowercase();
    if configured.iter().any(|c| {
        let c = c.trim().trim_end_matches('/').to_ascii_lowercase();
        !c.is_empty() && (c == normalized || origin_host(&normalized).is_some_and(|h| h == c))
    }) {
        return true;
    }
    let Some(host) = origin_host(&normalized) else {
        return false;
    };
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => private_v4(v4),
            IpAddr::V6(v6) => private_v6(v6),
        };
    }
    host == "localhost"
        || host.ends_with(".localhost")
        || host.rsplit_once('.').is_some_and(|(_, tld)| tld == "local")
        || own_hostnames.iter().any(|own| {
            let own = own.to_ascii_lowercase();
            host == own || host == format!("{own}.local")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own() -> Vec<String> {
        vec!["observatory".to_owned()]
    }

    #[test]
    fn local_origins_pass() {
        for origin in [
            "http://localhost:3000",
            "https://127.0.0.1:7420",
            "http://[::1]:8080",
            "http://192.168.1.20",
            "http://10.0.0.5:9000",
            "http://172.16.4.2",
            "http://169.254.1.1",
            "http://[fd12::1]",
            "http://pi.local:7420",
            "http://observatory",
            "https://Observatory.local",
        ] {
            assert!(origin_allowed(origin, &own(), &[]), "{origin}");
        }
    }

    #[test]
    fn foreign_origins_are_refused() {
        for origin in [
            "https://evil.example.com",
            "http://8.8.8.8",
            "http://[2001:db8::1]",
            "null",
            "http://observatory.evil.com",
            "http://localhost.evil.com",
            "not an origin",
        ] {
            assert!(!origin_allowed(origin, &own(), &[]), "{origin}");
        }
    }

    #[test]
    fn configured_origins_pass() {
        let configured = vec![
            "https://planner.example.org".to_owned(),
            "tools.example.org".to_owned(),
        ];
        assert!(origin_allowed(
            "https://planner.example.org/",
            &own(),
            &configured
        ));
        assert!(origin_allowed(
            "https://tools.example.org:8443",
            &own(),
            &configured
        ));
        assert!(!origin_allowed(
            "https://planner.example.org.evil.io",
            &own(),
            &configured
        ));
    }
}
