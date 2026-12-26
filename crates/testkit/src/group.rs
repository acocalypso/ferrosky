// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Two-instance simulator group for coordination tests: `rig-a` (leader) and `rig-b`
//! (follower) on one host, with hard kill and restart of either.

use crate::daemon::{self, Daemon, SpawnOptions};
use anyhow::{Context, ensure};
use ferrosky_proto::Scope;
use std::path::{Path, PathBuf};

/// Instance name of the leader.
pub const LEADER: &str = "rig-a";
/// Instance name of the follower.
pub const FOLLOWER: &str = "rig-b";
/// Group name used by the harness.
pub const GROUP: &str = "rig-pair";
/// Name of the follower's peer token in the leader's token store.
pub const FOLLOWER_TOKEN_NAME: &str = "peer-rig-b";

/// Extra configuration for the pair. Both instances run the simulator.
#[derive(Default)]
pub struct GroupOptions {
    /// Extra `[peers]` lines for `rig-a`, for example `max_wait_s = 5`.
    pub leader_peers: String,
    /// Extra `[peers]` lines for `rig-b`.
    pub follower_peers: String,
    /// Extra deployment sections for `rig-a` (must not contain `[peers]` or `[paths]`).
    pub leader_deployment: Option<String>,
    /// Extra deployment sections for `rig-b`.
    pub follower_deployment: Option<String>,
}

/// A running leader and follower. Dropping it kills both processes.
pub struct Group {
    /// The leader (`rig-a`).
    pub leader: Daemon,
    /// The follower (`rig-b`).
    pub follower: Daemon,
    /// Plaintext peer token the leader accepts from the follower.
    pub follower_peer_token: String,
    root: PathBuf,
    leader_port: u16,
    follower_port: u16,
    leader_admin: String,
    leader_read: String,
    follower_admin: String,
    follower_read: String,
}

fn toml_path(path: &Path) -> String {
    serde_json::json!(path.to_string_lossy()).to_string()
}

fn deployment(root: &Path, instance: &str, peers: &str, extra: Option<&str>) -> String {
    let claims = toml_path(&root.join(format!("claims-{instance}")));
    let mut text = format!(
        "[alpaca]\ndiscover = false\n[ascom]\nenabled = false\n[paths]\nclaim_runtime_dir = {claims}\n"
    );
    if let Some(extra) = extra {
        text.push_str(extra);
        text.push('\n');
    }
    text.push_str(peers);
    text
}

/// Start the leader, then the follower pointed at it. Neither uses port 7420 or the instance
/// `default`.
pub async fn spawn_pair(root: &Path, options: GroupOptions) -> anyhow::Result<Group> {
    ensure!(
        LEADER != "default" && FOLLOWER != "default",
        "the harness never uses the default instance"
    );
    let executable = daemon::binary().await?;
    let leader_peers = format!(
        "[peers]\ngroup = \"{GROUP}\"\nrole = \"leader\"\nexpected = [\"{FOLLOWER}\"]\n{}\n",
        options.leader_peers
    );
    let leader = daemon::spawn(
        executable,
        root,
        LEADER,
        SpawnOptions {
            port: Some(0),
            deployment: Some(deployment(
                root,
                LEADER,
                &leader_peers,
                options.leader_deployment.as_deref(),
            )),
            seed_tokens: vec![(FOLLOWER_TOKEN_NAME.to_owned(), Scope::Control)],
            ..SpawnOptions::default()
        },
    )
    .await
    .context("starting the leader")?;
    let follower_peer_token = leader
        .seeded_tokens
        .iter()
        .find(|(name, _)| name == FOLLOWER_TOKEN_NAME)
        .map(|(_, token)| token.clone())
        .context("the leader's peer token was not seeded")?;
    let leader_port = leader.listeners[0].port();
    ensure!(leader_port != 7420, "the harness must not use port 7420");

    let follower_peers = format!(
        "[peers]\ngroup = \"{GROUP}\"\nrole = \"follower\"\nleader = \"http://127.0.0.1:{leader_port}\"\ntoken = \"{follower_peer_token}\"\n{}\n",
        options.follower_peers
    );
    let follower = daemon::spawn(
        executable,
        root,
        FOLLOWER,
        SpawnOptions {
            port: Some(0),
            deployment: Some(deployment(
                root,
                FOLLOWER,
                &follower_peers,
                options.follower_deployment.as_deref(),
            )),
            ..SpawnOptions::default()
        },
    )
    .await
    .context("starting the follower")?;
    let follower_port = follower.listeners[0].port();
    ensure!(follower_port != 7420, "the harness must not use port 7420");

    Ok(Group {
        leader_admin: leader.admin_token.clone(),
        leader_read: leader.read_token.clone(),
        follower_admin: follower.admin_token.clone(),
        follower_read: follower.read_token.clone(),
        leader,
        follower,
        follower_peer_token,
        root: root.to_owned(),
        leader_port,
        follower_port,
    })
}

impl Group {
    /// Hard kill the leader without a shutdown.
    pub async fn kill_leader(&mut self) -> anyhow::Result<()> {
        self.leader.kill().await
    }

    /// Restart the leader on the same root, port and tokens.
    pub async fn restart_leader(&mut self) -> anyhow::Result<()> {
        self.leader = daemon::respawn(
            daemon::binary().await?,
            &self.root,
            LEADER,
            self.leader_port,
            true,
            self.leader_admin.clone(),
            self.leader_read.clone(),
        )
        .await
        .context("restarting the leader")?;
        Ok(())
    }

    /// Hard kill the follower without a shutdown.
    pub async fn kill_follower(&mut self) -> anyhow::Result<()> {
        self.follower.kill().await
    }

    /// Restart the follower on the same root, port and tokens.
    pub async fn restart_follower(&mut self) -> anyhow::Result<()> {
        self.follower = daemon::respawn(
            daemon::binary().await?,
            &self.root,
            FOLLOWER,
            self.follower_port,
            true,
            self.follower_admin.clone(),
            self.follower_read.clone(),
        )
        .await
        .context("restarting the follower")?;
        Ok(())
    }

    /// Path of the safety flag file of an instance: creating it makes the simulated safety
    /// monitor report unsafe, removing it makes it safe again. Wire it into the instance with
    /// `[sim.safety]` through [`GroupOptions`] (see [`Group::safety_flag_config`]).
    #[must_use]
    pub fn safety_flag(&self, instance: &str) -> PathBuf {
        safety_flag_path(&self.root, instance)
    }
}

fn safety_flag_path(root: &Path, instance: &str) -> PathBuf {
    root.join(format!("unsafe-{instance}.flag"))
}

impl Group {
    /// Deployment section that points an instance's simulated safety monitor at its flag file.
    /// Pass it in [`GroupOptions::leader_deployment`] or `follower_deployment`.
    #[must_use]
    pub fn safety_flag_config(root: &Path, instance: &str) -> String {
        format!(
            "[sim.safety]\nunsafe_flag_file = {}\n",
            toml_path(&safety_flag_path(root, instance))
        )
    }
}
