// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `[peers]` section of `ferroskyd.toml`: group membership, role and coordination policies.
//!
//! Keys are `snake_case` like every other `ferroskyd.toml` key; the JSON policy names on the
//! wire stay `camelCase` (see [`Policies::to_dto`]).

use ferrosky_proto::InstanceRole;
use ferrosky_proto::coord::{CoordPolicies, OnLeaderLostDto};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

/// Role of an instance inside a group.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PeerRole {
    /// Owns the mount and guider and issues barriers.
    #[default]
    Leader,
    /// Images in lockstep with the leader.
    Follower,
}

impl PeerRole {
    /// The wire role of an instance with this configuration.
    #[must_use]
    pub fn instance_role(self) -> InstanceRole {
        match self {
            Self::Leader => InstanceRole::Leader,
            Self::Follower => InstanceRole::Follower,
        }
    }
}

/// How a follower sees the leader's mount.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum FollowerMount {
    /// Mirror the leader's mount as `peer:mount`.
    #[default]
    #[serde(rename = "peer")]
    Peer,
    /// Use a local mount in read-only mode.
    #[serde(rename = "readOnly")]
    ReadOnly,
}

/// What a follower does when the leader link is lost.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OnLeaderLost {
    /// Keep imaging.
    #[default]
    Continue,
    /// Pause at the next boundary.
    Pause,
    /// Abort the sequence.
    Abort,
}

impl From<OnLeaderLostDto> for OnLeaderLost {
    fn from(value: OnLeaderLostDto) -> Self {
        match value {
            OnLeaderLostDto::Continue => Self::Continue,
            OnLeaderLostDto::Pause => Self::Pause,
            OnLeaderLostDto::Abort => Self::Abort,
        }
    }
}

impl From<OnLeaderLost> for OnLeaderLostDto {
    fn from(value: OnLeaderLost) -> Self {
        match value {
            OnLeaderLost::Continue => Self::Continue,
            OnLeaderLost::Pause => Self::Pause,
            OnLeaderLost::Abort => Self::Abort,
        }
    }
}

/// The `[peers]` section. Absent section means a standalone instance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag per documented TOML key"
)]
#[serde(default, deny_unknown_fields)]
pub struct PeersConfig {
    /// Group name, `[a-z0-9-]{1,32}`.
    pub group: String,
    /// Name of this instance in the group; the instance name when absent. Two computers may both
    /// have an instance `default`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Role of this instance (defaults to `leader`; the group name has no default).
    pub role: PeerRole,
    /// Follower only: base URL (`http://` or `https://`) of the leader.
    pub leader: Option<String>,
    /// Follower only: control token issued by the leader.
    pub token: Option<String>,
    /// Leader only: instance names of the expected followers.
    pub expected: Vec<String>,
    /// Follower only: how the leader's mount appears locally.
    pub mount: FollowerMount,
    /// Follower only: the wait, the reaction to a lost leader and what to follow are those of the
    /// leader once it has answered.
    pub leader_rules: bool,
    /// Longest wait for a peer in seconds (0..=3600).
    pub max_wait_s: u32,
    /// Time peers get to prepare; defaults to `max_wait_s + 30`.
    pub prepare_timeout_s: Option<u32>,
    /// Settling time after a mount move in seconds (1..=600).
    pub settle_timeout_s: u32,
    /// Window in which equal requests merge, seconds (0..=60).
    pub coalesce_s: u32,
    /// Follower reaction to a lost leader.
    pub on_leader_lost: OnLeaderLost,
    /// Pause followers while leader guiding is lost.
    pub pause_on_guiding_lost: bool,
    /// Followers adopt the leader's target.
    pub follow_target: bool,
    /// Followers follow the leader's sequence start and stop.
    pub follow_group_sequence: bool,
    /// A follower may move the mount itself.
    pub follower_may_move_mount: bool,
    /// Heartbeat period in seconds (1..=60).
    pub heartbeat_s: u32,
    /// Link is lost after this many seconds without a round trip (at least twice the heartbeat).
    pub link_lost_s: u32,
}

impl Default for PeersConfig {
    fn default() -> Self {
        Self {
            group: String::new(),
            name: None,
            role: PeerRole::default(),
            leader: None,
            token: None,
            expected: Vec::new(),
            mount: FollowerMount::default(),
            leader_rules: false,
            max_wait_s: 60,
            prepare_timeout_s: None,
            settle_timeout_s: 60,
            coalesce_s: 5,
            on_leader_lost: OnLeaderLost::default(),
            pause_on_guiding_lost: true,
            follow_target: false,
            follow_group_sequence: false,
            follower_may_move_mount: false,
            heartbeat_s: 5,
            link_lost_s: 15,
        }
    }
}

/// Resolved, validated configuration with durations.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "mirrors the TOML keys")]
pub struct Policies {
    /// Group name.
    pub group: String,
    /// Role of this instance.
    pub role: PeerRole,
    /// Leader base URL (follower only).
    pub leader: Option<String>,
    /// Peer token (follower only).
    pub token: Option<String>,
    /// Expected follower names (leader only).
    pub expected: Vec<String>,
    /// Follower mount mode.
    pub mount: FollowerMount,
    /// The rules of the leader apply (follower only).
    pub leader_rules: bool,
    /// Longest wait for a peer.
    pub max_wait: Duration,
    /// Time peers get to prepare.
    pub prepare_timeout: Duration,
    /// Settling time after a mount move.
    pub settle_timeout: Duration,
    /// Merge window for equal requests.
    pub coalesce: Duration,
    /// Reaction to a lost leader.
    pub on_leader_lost: OnLeaderLost,
    /// Pause followers while leader guiding is lost.
    pub pause_on_guiding_lost: bool,
    /// Followers adopt the leader's target.
    pub follow_target: bool,
    /// Followers follow the leader's sequence.
    pub follow_group_sequence: bool,
    /// A follower may move the mount.
    pub follower_may_move_mount: bool,
    /// Heartbeat period.
    pub heartbeat: Duration,
    /// Link-lost timeout.
    pub link_lost: Duration,
}

impl Policies {
    /// The wire form served by `GET coordination`.
    #[must_use]
    pub fn to_dto(&self) -> CoordPolicies {
        CoordPolicies {
            max_wait_s: secs(self.max_wait),
            prepare_timeout_s: secs(self.prepare_timeout),
            settle_timeout_s: secs(self.settle_timeout),
            coalesce_s: secs(self.coalesce),
            on_leader_lost: self.on_leader_lost.into(),
            pause_on_guiding_lost: self.pause_on_guiding_lost,
            follow_target: self.follow_target,
            follow_group_sequence: self.follow_group_sequence,
            follower_may_move_mount: self.follower_may_move_mount,
        }
    }
}

fn secs(duration: Duration) -> u32 {
    u32::try_from(duration.as_secs()).unwrap_or(u32::MAX)
}

fn name_ok(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn range(key: &str, value: u32, low: u32, high: u32) -> Result<(), String> {
    if (low..=high).contains(&value) {
        Ok(())
    } else {
        Err(format!("[peers] {key} must be within {low}..={high}"))
    }
}

/// `http://host[:port]` or `https://host[:port]` with an optional path and no whitespace.
fn url_ok(url: &str) -> bool {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"));
    rest.is_some_and(|rest| {
        let host = rest.split('/').next().unwrap_or_default();
        !host.is_empty() && !url.chars().any(char::is_whitespace)
    })
}

impl PeersConfig {
    /// The name of `instance` in the group.
    #[must_use]
    pub fn member_name<'a>(&'a self, instance: &'a str) -> &'a str {
        self.name.as_deref().unwrap_or(instance)
    }

    /// Check ranges and role-specific keys against this instance's name.
    ///
    /// # Errors
    ///
    /// Returns a message naming the offending key.
    pub fn validate(&self, instance: &str) -> Result<Policies, String> {
        if !name_ok(&self.group) {
            return Err(format!(
                "[peers] group '{}' must match [a-z0-9-]{{1,32}}",
                self.group
            ));
        }
        let instance = self.member_name(instance);
        if self.name.is_some() && !name_ok(instance) {
            return Err(format!(
                "[peers] name '{instance}' must match [a-z0-9-]{{1,32}}"
            ));
        }
        range("max_wait_s", self.max_wait_s, 0, 3600)?;
        range("settle_timeout_s", self.settle_timeout_s, 1, 600)?;
        range("coalesce_s", self.coalesce_s, 0, 60)?;
        range("heartbeat_s", self.heartbeat_s, 1, 60)?;
        let prepare = match self.prepare_timeout_s {
            Some(value) => {
                range("prepare_timeout_s", value, 0, 7200)?;
                value
            }
            None => self.max_wait_s + 30,
        };
        if self.link_lost_s < self.heartbeat_s.saturating_mul(2) {
            return Err(format!(
                "[peers] link_lost_s ({}) must be at least twice heartbeat_s ({})",
                self.link_lost_s, self.heartbeat_s
            ));
        }
        match self.role {
            PeerRole::Leader => {
                if self.leader.is_some() || self.token.is_some() {
                    return Err("[peers] leader and token are follower keys".into());
                }
                for name in &self.expected {
                    if !name_ok(name) {
                        return Err(format!(
                            "[peers] expected '{name}' must match [a-z0-9-]{{1,32}}"
                        ));
                    }
                    if name == instance {
                        return Err("[peers] expected must not list this instance".into());
                    }
                }
                let mut sorted: Vec<&String> = self.expected.iter().collect();
                sorted.sort();
                sorted.dedup();
                if sorted.len() != self.expected.len() {
                    return Err("[peers] expected lists an instance twice".into());
                }
            }
            PeerRole::Follower => {
                let Some(leader) = self.leader.as_deref() else {
                    return Err("[peers] a follower needs leader".into());
                };
                if !url_ok(leader) {
                    return Err(format!(
                        "[peers] leader '{leader}' must be an http:// or https:// URL"
                    ));
                }
                if self.token.as_deref().is_none_or(str::is_empty) {
                    return Err("[peers] a follower needs token".into());
                }
                if !self.expected.is_empty() {
                    return Err("[peers] expected is a leader key".into());
                }
            }
        }
        Ok(Policies {
            group: self.group.clone(),
            role: self.role,
            leader: self.leader.clone(),
            token: self.token.clone(),
            expected: self.expected.clone(),
            mount: self.mount,
            leader_rules: self.leader_rules && self.role == PeerRole::Follower,
            max_wait: Duration::from_secs(self.max_wait_s.into()),
            prepare_timeout: Duration::from_secs(prepare.into()),
            settle_timeout: Duration::from_secs(self.settle_timeout_s.into()),
            coalesce: Duration::from_secs(self.coalesce_s.into()),
            on_leader_lost: self.on_leader_lost,
            pause_on_guiding_lost: self.pause_on_guiding_lost,
            follow_target: self.follow_target,
            follow_group_sequence: self.follow_group_sequence,
            follower_may_move_mount: self.follower_may_move_mount,
            heartbeat: Duration::from_secs(self.heartbeat_s.into()),
            link_lost: Duration::from_secs(self.link_lost_s.into()),
        })
    }
}

/// True when `leader` (a follower's leader URL) points at one of this daemon's own listeners,
/// which would make the follower talk to itself. `own` are the network addresses of this computer,
/// at which a listener on all interfaces answers.
#[must_use]
pub fn leader_is_self(leader: &str, listeners: &[SocketAddr], own: &[IpAddr]) -> bool {
    let (default_port, rest) = if let Some(rest) = leader.strip_prefix("https://") {
        (443, rest)
    } else if let Some(rest) = leader.strip_prefix("http://") {
        (80, rest)
    } else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => match port.parse::<u16>() {
            Ok(port) => (host, port),
            Err(_) => return false,
        },
        _ => (authority, default_port),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let ip: Option<IpAddr> = if host.eq_ignore_ascii_case("localhost") {
        Some(IpAddr::V4(Ipv4Addr::LOCALHOST))
    } else {
        host.parse().ok()
    };
    let Some(ip) = ip else {
        return false;
    };
    listeners.iter().any(|addr| {
        addr.port() == port
            && (addr.ip() == ip
                || (addr.ip().is_unspecified() && (ip.is_loopback() || own.contains(&ip)))
                || (addr.ip().is_loopback() && ip.is_loopback())
                || ip.is_unspecified())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leader() -> PeersConfig {
        toml::from_str("group = \"obs\"\nrole = \"leader\"\nexpected = [\"rig-b\"]\n")
            .expect("leader config")
    }

    fn follower() -> PeersConfig {
        toml::from_str(
            "group = \"obs\"\nrole = \"follower\"\nleader = \"http://127.0.0.1:7421\"\ntoken = \"t\"\n",
        )
        .expect("follower config")
    }

    #[test]
    fn defaults_resolve() {
        let policies = leader().validate("rig-a").expect("valid");
        assert_eq!(policies.max_wait, Duration::from_secs(60));
        assert_eq!(policies.prepare_timeout, Duration::from_secs(90));
        assert_eq!(policies.settle_timeout, Duration::from_secs(60));
        assert_eq!(policies.coalesce, Duration::from_secs(5));
        assert_eq!(policies.heartbeat, Duration::from_secs(5));
        assert_eq!(policies.link_lost, Duration::from_secs(15));
        assert_eq!(policies.on_leader_lost, OnLeaderLost::Continue);
        assert!(policies.pause_on_guiding_lost);
        assert!(!policies.follow_target);
        assert_eq!(follower().mount, FollowerMount::Peer);
        let dto = policies.to_dto();
        assert_eq!(dto.max_wait_s, 60);
        assert_eq!(dto.prepare_timeout_s, 90);
        assert_eq!(dto.on_leader_lost, OnLeaderLostDto::Continue);
    }

    #[test]
    fn prepare_timeout_follows_max_wait_until_set() {
        let mut cfg = leader();
        cfg.max_wait_s = 100;
        assert_eq!(
            cfg.validate("rig-a").expect("valid").prepare_timeout,
            Duration::from_secs(130)
        );
        cfg.prepare_timeout_s = Some(10);
        assert_eq!(
            cfg.validate("rig-a").expect("valid").prepare_timeout,
            Duration::from_secs(10)
        );
    }

    #[test]
    fn every_range_is_enforced() {
        type Change = fn(&mut PeersConfig);
        let cases: [(&str, Change); 12] = [
            ("max_wait_s", |c| c.max_wait_s = 3601),
            ("settle_timeout_s", |c| c.settle_timeout_s = 0),
            ("settle_timeout_s", |c| c.settle_timeout_s = 601),
            ("coalesce_s", |c| c.coalesce_s = 61),
            ("heartbeat_s", |c| c.heartbeat_s = 0),
            ("heartbeat_s", |c| {
                c.heartbeat_s = 61;
                c.link_lost_s = 200;
            }),
            ("link_lost_s", |c| c.link_lost_s = 9),
            ("prepare_timeout_s", |c| c.prepare_timeout_s = Some(7201)),
            ("group", |c| c.group = String::new()),
            ("group", |c| c.group = "Upper".into()),
            ("group", |c| c.group = "a".repeat(33)),
            ("expected", |c| c.expected = vec!["bad name".into()]),
        ];
        for (key, change) in cases {
            let mut cfg = leader();
            change(&mut cfg);
            let error = cfg.validate("rig-a").expect_err(key);
            assert!(error.contains(key), "{key}: {error}");
        }
        let mut cfg = leader();
        cfg.max_wait_s = 0;
        cfg.coalesce_s = 0;
        cfg.heartbeat_s = 1;
        cfg.link_lost_s = 2;
        assert!(cfg.validate("rig-a").is_ok());
    }

    #[test]
    fn leader_rejects_follower_keys_and_self() {
        let mut cfg = leader();
        cfg.leader = Some("http://x".into());
        assert!(cfg.validate("rig-a").is_err());
        let mut cfg = leader();
        cfg.token = Some("t".into());
        assert!(cfg.validate("rig-a").is_err());
        assert!(leader().validate("rig-b").is_err());
        let mut cfg = leader();
        cfg.expected = vec!["rig-b".into(), "rig-b".into()];
        assert!(cfg.validate("rig-a").is_err());
    }

    #[test]
    fn follower_needs_leader_and_token() {
        assert!(follower().validate("rig-b").is_ok());
        let mut cfg = follower();
        cfg.leader = None;
        assert!(cfg.validate("rig-b").is_err());
        let mut cfg = follower();
        cfg.token = None;
        assert!(cfg.validate("rig-b").is_err());
        let mut cfg = follower();
        cfg.token = Some(String::new());
        assert!(cfg.validate("rig-b").is_err());
        let mut cfg = follower();
        cfg.leader = Some("ftp://host".into());
        assert!(cfg.validate("rig-b").is_err());
        let mut cfg = follower();
        cfg.expected = vec!["rig-c".into()];
        assert!(cfg.validate("rig-b").is_err());
    }

    #[test]
    fn leader_url_equal_to_own_listener_is_detected() {
        let own: Vec<SocketAddr> = vec!["0.0.0.0:7421".parse().expect("addr")];
        assert!(leader_is_self("http://127.0.0.1:7421", &own, &[]));
        assert!(leader_is_self("http://localhost:7421/", &own, &[]));
        assert!(!leader_is_self("http://127.0.0.1:7422", &own, &[]));
        assert!(!leader_is_self("http://rig-a.local:7421", &own, &[]));
        let local: Vec<SocketAddr> = vec!["127.0.0.1:9000".parse().expect("addr")];
        assert!(leader_is_self("http://[::1]:9000", &local, &[]));
        assert!(!leader_is_self("http://192.168.1.5:9000", &local, &[]));
        // Two computers use the same port; only the own address is this daemon.
        let all = ["0.0.0.0:7420".parse().unwrap()];
        let here = ["192.168.1.6".parse().unwrap()];
        assert!(leader_is_self("http://127.0.0.1:7420", &all, &here));
        assert!(leader_is_self("http://192.168.1.6:7420", &all, &here));
        assert!(!leader_is_self("http://192.168.1.5:7420", &all, &here));
    }

    #[test]
    fn unknown_key_is_an_error() {
        let result: Result<PeersConfig, _> = toml::from_str("group = \"obs\"\nbogus = 1\n");
        assert!(result.is_err());
    }

    #[test]
    fn snake_case_keys_and_enums_parse() {
        let cfg: PeersConfig = toml::from_str(
            "group = \"obs\"\nrole = \"follower\"\nleader = \"https://h:1\"\ntoken = \"t\"\n\
             mount = \"readOnly\"\non_leader_lost = \"pause\"\nmax_wait_s = 5\n",
        )
        .expect("parse");
        assert_eq!(cfg.mount, FollowerMount::ReadOnly);
        assert_eq!(cfg.on_leader_lost, OnLeaderLost::Pause);
        assert_eq!(cfg.role.instance_role(), InstanceRole::Follower);
        let dto = cfg.validate("rig-b").expect("valid").to_dto();
        assert_eq!(dto.on_leader_lost, OnLeaderLostDto::Pause);
        assert_eq!(dto.max_wait_s, 5);
    }
}
