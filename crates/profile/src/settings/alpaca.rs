// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Profile-specific Alpaca Direct endpoints.

use std::collections::HashSet;

use crate::validate::{Violation, push};

/// Accept a host and port or an HTTP(S) base URL and return its normalized URL.
#[must_use]
pub fn normalize_alpaca_host(input: &str) -> Option<url::Url> {
    let input = input.trim();
    if input.is_empty() || input.chars().any(char::is_control) {
        return None;
    }
    let mut url = if input.contains("://") {
        url::Url::parse(input)
    } else {
        url::Url::parse(&format!("http://{input}"))
    }
    .ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || url.port() == Some(0)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    if !url.path().ends_with('/') {
        url.path_segments_mut().ok()?.push("");
    }
    Some(url)
}

pub(super) fn validate(hosts: &[String], out: &mut Vec<Violation>) {
    let mut seen = HashSet::new();
    for (index, host) in hosts.iter().enumerate() {
        let pointer = format!("/alpacaHosts/{index}");
        match normalize_alpaca_host(host) {
            Some(url) => {
                if !seen.insert(url) {
                    push(out, &pointer, "duplicate Alpaca server".to_owned());
                }
            }
            None => push(
                out,
                &pointer,
                "expected a host and port or HTTP(S) base URL without credentials, query or fragment"
                    .to_owned(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_host_ports_and_absolute_urls() {
        assert_eq!(
            normalize_alpaca_host("  [::1]:11111 ").map(|url| url.to_string()),
            Some("http://[::1]:11111/".into())
        );
        assert_eq!(
            normalize_alpaca_host("HTTPS://OBSERVATORY.LOCAL/alpaca").map(|url| url.to_string()),
            Some("https://observatory.local/alpaca/".into())
        );
    }

    #[test]
    fn rejects_duplicates_and_invalid_addresses() {
        let hosts = [
            "scope.local:11111",
            "http://scope.local:11111/",
            "file:///host",
            "http://user:password@host",
            "host:0",
        ]
        .map(str::to_owned);
        let mut issues = Vec::new();
        validate(&hosts, &mut issues);
        assert_eq!(
            issues.iter().map(|item| &item.pointer).collect::<Vec<_>>(),
            [
                "/alpacaHosts/1",
                "/alpacaHosts/2",
                "/alpacaHosts/3",
                "/alpacaHosts/4"
            ]
        );
    }
}
