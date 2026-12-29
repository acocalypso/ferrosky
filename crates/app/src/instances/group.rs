// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The group a user has set up through the API: `<data>/group.json`. It takes precedence over
//! `[peers]` in `ferroskyd.toml` and counts from the next start of the daemon.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ferrosky_coord::config::{FollowerMount, PeerRole, PeersConfig};
use ferrosky_profile::ProfileStore;
use ferrosky_profile::settings::{DeviceSelection, GuidingSource};
use ferrosky_proto::instances::{
    GroupInvitationDto, GroupMemberDto, GroupRulesDto, GroupSetupDto, GroupSource,
};
use ferrosky_proto::{HealthDto, InstanceRole, ProblemCode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Refusal;
use crate::CoreHandle;
use crate::instance::validate_name;

/// Time a leader gets to answer when an instance joins.
const PROBE: Duration = Duration::from_secs(3);
/// Marks a code of this kind.
const CODE: &str = "fskgroup-";
/// Time for the answer to reach the client before the daemon restarts.
pub(super) const ANSWER_FIRST: Duration = Duration::from_millis(400);

/// The stored choice.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct GroupFile {
    /// The group, or none although the configuration file names one.
    pub(super) peers: Option<PeersConfig>,
    /// The leader runs on this computer under this name; its address is looked up at every start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) leader_instance: Option<String>,
    /// The mount this instance used before it followed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) own_mount: Option<DeviceSelection>,
}

impl GroupFile {
    pub(super) fn read(data: &Path) -> Option<Self> {
        let file = data.join("group.json");
        let bytes = std::fs::read(&file).ok()?;
        match serde_json::from_slice(&bytes) {
            Ok(stored) => Some(stored),
            Err(error) => {
                tracing::error!(file = %file.display(), %error, "ignoring the stored group");
                None
            }
        }
    }

    pub(super) fn write(&self, data: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        crate::paths::atomic_write(&data.join("group.json"), &bytes)
    }
}

/// The group of an instance that starts: the stored one, else that of the configuration file.
pub(crate) fn resolve(
    configured: Option<PeersConfig>,
    instance: &str,
    data: &Path,
) -> Option<PeersConfig> {
    let Some(stored) = GroupFile::read(data) else {
        return configured;
    };
    let peers = stored.peers?;
    match peers.validate(instance) {
        Ok(_) => Some(peers),
        Err(error) => {
            // The daemon must start, or nobody could correct the group.
            tracing::error!(%error, "ignoring the stored group");
            None
        }
    }
}

/// Give a follower the mount of its leader, and the mount it had before back when it left. Only
/// for a group set up through the API: the author of a configuration file chooses the mount there.
pub(crate) fn follow_mount(profiles: &ProfileStore, peers: Option<&PeersConfig>, data: &Path) {
    let Some(mut stored) = GroupFile::read(data) else {
        return;
    };
    let peer = ferrosky_dev_peer::MOUNT_ID;
    let follows = peers.is_some_and(|peers| {
        peers.role == PeerRole::Follower && peers.mount == FollowerMount::Peer
    });
    let active = profiles.active();
    let mount = &active.settings.devices.mount;
    let mirrored = mount.device_id.as_deref() == Some(peer);
    if follows == mirrored {
        return;
    }
    let next = if follows {
        stored.own_mount = Some(mount.clone());
        DeviceSelection {
            device_id: Some(peer.to_owned()),
            auto_connect: true,
            read_only: false,
        }
    } else {
        stored.own_mount.take().unwrap_or_default()
    };
    if let Err(error) = stored.write(data) {
        tracing::warn!(%error, "could not remember the mount of this instance");
        return;
    }
    let changed = profiles.update_settings(active.id, |settings| {
        settings.devices.mount = next;
        if !follows && settings.guiding.source == GuidingSource::Peer {
            settings.guiding.source = GuidingSource::Internal;
        }
    });
    if let Err(error) = changed {
        tracing::warn!(%error, "could not change the mount of this instance");
    }
}

pub(super) fn rules_of(peers: &PeersConfig) -> GroupRulesDto {
    GroupRulesDto {
        max_wait_s: peers.max_wait_s,
        on_leader_lost: peers.on_leader_lost.into(),
        follow_target: peers.follow_target,
        follow_group_sequence: peers.follow_group_sequence,
    }
}

pub(super) fn apply_rules(peers: &mut PeersConfig, rules: GroupRulesDto) {
    if peers.max_wait_s != rules.max_wait_s {
        peers.max_wait_s = rules.max_wait_s;
        peers.prepare_timeout_s = None;
    }
    peers.on_leader_lost = rules.on_leader_lost.into();
    peers.follow_target = rules.follow_target;
    peers.follow_group_sequence = rules.follow_group_sequence;
}

pub(super) fn invalid(message: impl Into<String>) -> Refusal {
    let message = message.into();
    Refusal::new(ProblemCode::ValidationFailed, "group-invalid", &message).with("message", message)
}

/// The group `core` is set up for. `local` names the instances on this computer.
#[must_use]
pub fn describe(core: &CoreHandle, local: &[String]) -> GroupSetupDto {
    let stored = GroupFile::read(&core.paths().data);
    let source = match &stored {
        Some(GroupFile { peers: Some(_), .. }) => GroupSource::Api,
        None if core.config().peers.is_some() => GroupSource::File,
        _ => GroupSource::None,
    };
    let peers = match stored {
        Some(stored) => stored.peers,
        None => core.config().peers.clone(),
    };
    let role = peers
        .as_ref()
        .map_or(InstanceRole::Standalone, |peers| peers.role.instance_role());
    let peers = peers.unwrap_or_else(|| PeersConfig {
        // A proposal that covers the usual long exposures: a dither within one costs the frame.
        max_wait_s: 600,
        ..PeersConfig::default()
    });
    GroupSetupDto {
        source,
        name: (!peers.group.is_empty()).then(|| peers.group.clone()),
        role,
        leader_url: peers.leader.clone(),
        followers: peers
            .expected
            .iter()
            .map(|name| GroupMemberDto {
                name: name.clone(),
                remote: !local.contains(name),
            })
            .collect(),
        rules: rules_of(&peers),
    }
}

/// What an invitation carries.
#[derive(Serialize, Deserialize)]
struct Code {
    group: String,
    name: String,
    token: String,
    leader: Uuid,
    urls: Vec<String>,
    /// The rules at that time, until the leader answers for the first time.
    rules: GroupRulesDto,
}

/// Let an instance on another computer join under `name`. `addresses` are those of this daemon
/// in the network.
///
/// # Errors
/// This instance does not lead a group, the name is unusable or nothing in the network can reach
/// this daemon.
pub async fn invite(
    core: &CoreHandle,
    name: &str,
    addresses: &[SocketAddr],
) -> Result<GroupInvitationDto, Refusal> {
    if core.role() != InstanceRole::Leader {
        return Err(Refusal::new(
            ProblemCode::InvalidState,
            "coordination-not-leader",
            "only the leader of a group can invite",
        ));
    }
    if addresses.is_empty() {
        return Err(Refusal::new(
            ProblemCode::InvalidState,
            "group-not-in-network",
            "this daemon does not accept connections from the network",
        ));
    }
    validate_name(name).map_err(invalid)?;
    let scheme = if core.config().api.tls.is_some() {
        "https"
    } else {
        "http"
    };
    let urls = addresses
        .iter()
        .map(|at| format!("{scheme}://{at}"))
        .collect();
    let (core, name) = (core.clone(), name.to_owned());
    tokio::task::spawn_blocking(move || {
        let data = core.paths().data.clone();
        let mut stored = GroupFile::read(&data).unwrap_or_default();
        let mut peers = stored
            .peers
            .take()
            .or_else(|| core.config().peers.clone())
            .unwrap_or_default();
        if !peers.expected.contains(&name) {
            peers.expected.push(name.clone());
        }
        peers.validate(&core.instance().name).map_err(invalid)?;
        let (group, rules) = (peers.group.clone(), rules_of(&peers));
        let token = core
            .tokens()
            .replace(&format!("peer-{name}"), ferrosky_proto::Scope::Control)
            .map_err(Refusal::internal)?;
        stored.peers = Some(peers);
        stored.write(&data).map_err(Refusal::internal)?;
        let code = serde_json::to_vec(&Code {
            group,
            name: name.clone(),
            token,
            leader: core.instance().id,
            urls,
            rules,
        })
        .map_err(Refusal::internal)?;
        Ok(GroupInvitationDto {
            name,
            code: format!("{CODE}{}", URL_SAFE_NO_PAD.encode(code)),
        })
    })
    .await
    .map_err(Refusal::internal)?
}

fn read_code(code: &str) -> Option<Code> {
    // A chat or a mail may break the line.
    let code: String = code.split_whitespace().collect();
    let bytes = URL_SAFE_NO_PAD.decode(code.strip_prefix(CODE)?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The address of the leader that answers from here.
async fn reach(code: &Code) -> Option<String> {
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(PROBE)
        .build()
        .ok()?;
    let probes = code.urls.iter().map(|url| {
        let http = http.clone();
        async move {
            let health = http
                .get(format!("{url}/api/v1/system/health"))
                .send()
                .await
                .ok()?
                .json::<HealthDto>()
                .await
                .ok()?;
            (health.instance_id == Some(code.leader)).then(|| url.clone())
        }
    });
    futures::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
        .next()
}

fn free_to_change(core: &CoreHandle, force: bool) -> Result<(), Refusal> {
    // A restart of the main instance takes the others along.
    if !force && core.busy_with().is_some() {
        return Err(Refusal::busy(&core.instance().name));
    }
    Ok(())
}

fn restart_soon(core: &CoreHandle) {
    let core = core.clone();
    tokio::spawn(async move {
        tokio::time::sleep(ANSWER_FIRST).await;
        if let Err(error) = core.request_restart() {
            tracing::debug!(%error, "the daemon ends already");
        }
    });
}

/// Join the group of another computer. This instance restarts shortly after.
///
/// # Errors
/// The code is damaged, the leader does not answer, or this instance is in a group or working.
pub async fn join(core: &CoreHandle, code: &str, force: bool) -> Result<(), Refusal> {
    let code = read_code(code).ok_or_else(|| {
        Refusal::new(
            ProblemCode::ValidationFailed,
            "group-code-invalid",
            "this is not a complete group code",
        )
    })?;
    if core.role() != InstanceRole::Standalone {
        return Err(Refusal::new(
            ProblemCode::InvalidState,
            "group-exists",
            "this instance already belongs to a group",
        ));
    }
    free_to_change(core, force)?;
    let leader = reach(&code).await.ok_or_else(|| {
        Refusal::new(
            ProblemCode::Unavailable,
            "group-leader-unreachable",
            "the leader does not answer at any of its addresses",
        )
        .with("addresses", code.urls.join(", "))
    })?;
    let mut peers = PeersConfig {
        group: code.group,
        name: Some(code.name),
        role: PeerRole::Follower,
        leader: Some(leader),
        token: Some(code.token),
        leader_rules: true,
        ..PeersConfig::default()
    };
    apply_rules(&mut peers, code.rules);
    peers.validate(&core.instance().name).map_err(invalid)?;
    store(core, Some(peers)).await?;
    restart_soon(core);
    Ok(())
}

async fn store(core: &CoreHandle, peers: Option<PeersConfig>) -> Result<(), Refusal> {
    let data = core.paths().data.clone();
    tokio::task::spawn_blocking(move || {
        GroupFile {
            peers,
            ..GroupFile::read(&data).unwrap_or_default()
        }
        .write(&data)
    })
    .await
    .map_err(Refusal::internal)?
    .map_err(Refusal::internal)
}

/// Take only this instance out of its group.
pub(super) async fn leave(core: &CoreHandle, force: bool) -> Result<(), Refusal> {
    free_to_change(core, force)?;
    store(core, None).await?;
    restart_soon(core);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_group_wins_and_a_damaged_one_does_not_stop_the_daemon() {
        let data = tempfile::tempdir().unwrap();
        let leader = |group: &str| PeersConfig {
            group: group.to_owned(),
            ..PeersConfig::default()
        };
        let configured = Some(leader("file"));
        assert_eq!(resolve(configured.clone(), "a", data.path()), configured);
        let stored = |peers| GroupFile {
            peers,
            ..GroupFile::default()
        };
        stored(Some(leader("api"))).write(data.path()).unwrap();
        assert_eq!(
            resolve(configured.clone(), "a", data.path()),
            Some(leader("api"))
        );
        // Left the group although the file names one.
        stored(None).write(data.path()).unwrap();
        assert_eq!(resolve(configured.clone(), "a", data.path()), None);
        stored(Some(leader("Not Valid")))
            .write(data.path())
            .unwrap();
        assert_eq!(resolve(None, "a", data.path()), None);
    }

    #[test]
    fn a_follower_gets_the_mount_of_the_leader_and_its_own_back() {
        let data = tempfile::tempdir().unwrap();
        let profiles = ProfileStore::open(
            &data.path().join("profiles"),
            std::sync::Arc::new(ferrosky_core::clock::SystemClock),
        )
        .unwrap();
        let own = DeviceSelection {
            device_id: Some("indi:127.0.0.1:7624/Mount".to_owned()),
            auto_connect: true,
            read_only: false,
        };
        let id = profiles.active().id;
        profiles
            .update_settings(id, |settings| settings.devices.mount = own.clone())
            .unwrap();
        let follower = PeersConfig {
            role: PeerRole::Follower,
            ..PeersConfig::default()
        };
        let mount = || profiles.active().settings.devices.mount.clone();
        // A group from the configuration file leaves the choice alone.
        follow_mount(&profiles, Some(&follower), data.path());
        assert_eq!(mount(), own);

        GroupFile::default().write(data.path()).unwrap();
        for _ in 0..2 {
            follow_mount(&profiles, Some(&follower), data.path());
            assert_eq!(
                mount().device_id.as_deref(),
                Some(ferrosky_dev_peer::MOUNT_ID)
            );
        }
        for _ in 0..2 {
            follow_mount(&profiles, None, data.path());
            assert_eq!(mount(), own);
        }
    }

    #[test]
    fn a_code_survives_line_breaks_but_not_damage() {
        let code = Code {
            group: "obs".into(),
            name: "rig-b".into(),
            token: "fsk_x".into(),
            leader: Uuid::nil(),
            urls: vec!["http://192.168.1.2:7420".into()],
            rules: rules_of(&PeersConfig::default()),
        };
        let text = format!(
            "{CODE}{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&code).unwrap())
        );
        let (a, b) = text.split_at(20);
        assert_eq!(read_code(&format!(" {a}\n{b} ")).unwrap().name, "rig-b");
        assert!(read_code(&text[..text.len() - 5]).is_none());
        assert!(read_code("hello").is_none());
    }
}
