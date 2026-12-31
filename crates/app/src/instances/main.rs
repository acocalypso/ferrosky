// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What the main instance does with the others: it keeps the list (`<data>/instances.json`),
//! starts the programs, looks after them and changes their files while they do not run.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ferrosky_coord::config::{FollowerMount, PeerRole, PeersConfig};
use ferrosky_core::kind::DeviceKind;
use ferrosky_profile::Profile;
use ferrosky_profile::settings::{DeviceSelection, DeviceSelections, IndiMode};
use ferrosky_proto::instances::{
    CreateInstanceRequest, DevicesOfInstanceDto, GroupRequest, InstanceAccessDto,
    InstanceDevicesDto, InstancesDto, LocalInstanceDto, LocalInstanceState,
};
use ferrosky_proto::{PairedClientDto, ProblemCode, Scope};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::sync::watch;
use uuid::Uuid;

use super::devices::{self, Rig};
use super::group::{self, GroupFile, invalid};
use super::link::{Line, Question, Shared, Side, Status};
use super::{Command, EXIT_RESTART, Refusal, Text, admit, own};
use crate::config;
use crate::core::{CoreHandle, WeakCore};
use crate::instance::{self, EXIT_ALREADY_RUNNING};
use crate::paths::{Paths, Roots, atomic_write};
use crate::tokens::TokenStore;

/// Pauses before the next start of an instance that ended on its own.
const RETRY: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(10),
    Duration::from_secs(30),
];
/// An instance that ran this long starts with the first pause again.
const STEADY: Duration = Duration::from_secs(120);
/// Time an instance gets to save its images and disconnect its devices.
const STOP: Duration = Duration::from_secs(20);
/// Longest wait for the devices of a running instance; its files tell the rest.
const LIVE: Duration = Duration::from_secs(3);

/// Whether the program of an instance does not run and will not start on its own.
fn rests(state: LocalInstanceState) -> bool {
    matches!(
        state,
        LocalInstanceState::Stopped | LocalInstanceState::Failed
    )
}

/// Which ports the started instances get.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ports {
    /// The standard port plus the number of the instance.
    Standard,
    /// This port plus the number of the instance, for a main instance on a port of its own.
    From(u16),
    /// Any free port.
    Free,
}

/// How the main instance starts the program for another one.
#[derive(Clone, Debug)]
pub struct Launcher {
    /// The program.
    pub program: PathBuf,
    /// Options besides the name and the port.
    pub args: Vec<OsString>,
    /// The directories of the main instance.
    pub roots: Roots,
    /// The directories before the configuration file moves any: there the program looks for its
    /// configuration file.
    pub config_roots: Roots,
    /// The configuration file of the main instance.
    pub config_file: PathBuf,
    /// Ports.
    pub ports: Ports,
}

impl Launcher {
    fn paths(&self, name: &str) -> Paths {
        self.roots.paths(name)
    }

    fn config_file(&self, name: &str) -> PathBuf {
        self.config_roots.paths(name).config_file
    }

    fn port(&self, name: &str) -> io::Result<u16> {
        let slot = instance::reserve(name, &self.roots)?;
        match self.ports {
            Ports::Standard => Ok(config::DEFAULT_PORT.saturating_add(slot)),
            Ports::From(port) => Ok(port.saturating_add(slot)),
            Ports::Free => Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
                .local_addr()?
                .port()),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    /// Name of every managed instance and whether it starts with the main one.
    instances: BTreeMap<String, bool>,
}

struct Entry {
    enabled: bool,
    want: watch::Sender<bool>,
    state: LocalInstanceState,
    port: u16,
    status: Status,
    error: Option<String>,
    line: Option<Line>,
}

pub(super) struct Main {
    launcher: Launcher,
    file: PathBuf,
    entries: Mutex<BTreeMap<String, Entry>>,
    changed: watch::Sender<()>,
    /// One change of the list or the group at a time.
    changing: Arc<tokio::sync::Mutex<()>>,
    core: OnceLock<WeakCore>,
}

/// How a run of the program ended.
enum End {
    /// As wanted.
    Stopped,
    /// It asks to be started again.
    Again,
    /// Somebody shut it down.
    Quit,
    /// On its own, with the last words.
    Broke(String),
}

impl Main {
    pub(super) fn open(launcher: Launcher, data: &Path) -> Arc<Self> {
        let file = data.join("instances.json");
        let stored = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::error!(file = %file.display(), %error, "ignoring the list of instances");
                Stored::default()
            }),
            Err(_) => Stored::default(),
        };
        let entries = stored
            .instances
            .into_iter()
            .filter(|(name, _)| instance::validate_name(name).is_ok())
            .map(|(name, enabled)| (name, Entry::new(enabled)))
            .collect();
        Arc::new(Self {
            launcher,
            file,
            entries: Mutex::new(entries),
            changed: watch::Sender::new(()),
            changing: Arc::default(),
            core: OnceLock::new(),
        })
    }

    pub(super) fn start(self: &Arc<Self>, core: WeakCore) {
        let _ = self.core.set(core);
        let names: Vec<_> = self
            .entries
            .lock()
            .iter()
            .map(|(name, entry)| (name.clone(), entry.want.subscribe()))
            .collect();
        for (name, want) in names {
            tokio::spawn(self.clone().look_after(name, want));
        }
    }

    fn core(&self) -> Result<CoreHandle, Refusal> {
        self.core
            .get()
            .and_then(WeakCore::upgrade)
            .ok_or_else(Refusal::unreachable)
    }

    fn update(&self, name: &str, change: impl FnOnce(&mut Entry)) {
        if let Some(entry) = self.entries.lock().get_mut(name) {
            change(entry);
        }
        self.changed.send_replace(());
    }

    /// Wait until `done` holds for the instance or it is gone.
    async fn until(&self, name: &str, done: impl Fn(&Entry) -> bool) {
        let mut changed = self.changed.subscribe();
        loop {
            if self.entries.lock().get(name).is_none_or(&done) {
                return;
            }
            if changed.changed().await.is_err() {
                return;
            }
        }
    }

    async fn store(&self) -> Result<(), Refusal> {
        let stored = Stored {
            instances: self
                .entries
                .lock()
                .iter()
                .map(|(name, entry)| (name.clone(), entry.enabled))
                .collect(),
        };
        let file = self.file.clone();
        blocking(move || {
            atomic_write(
                &file,
                &serde_json::to_vec_pretty(&stored).map_err(io::Error::other)?,
            )
        })
        .await
    }

    /// The first working instance of `names`, or of all.
    pub(super) fn busy(&self, names: Option<&BTreeSet<String>>) -> Option<String> {
        self.entries
            .lock()
            .iter()
            .filter(|(name, entry)| {
                names.is_none_or(|names| names.contains(*name))
                    && entry.state == LocalInstanceState::Running
                    && entry.status.busy
            })
            .map(|(name, _)| name.clone())
            .next()
    }

    fn shared(core: &CoreHandle) -> Shared {
        Shared {
            password: core.tokens().password_hash(),
            web: core.web().settings(),
        }
    }

    pub(super) fn share(&self) {
        let Ok(core) = self.core() else { return };
        let shared = Self::shared(&core);
        for entry in self.entries.lock().values() {
            if let Some(line) = &entry.line {
                line.tell_shared(shared.clone());
            }
        }
    }

    pub(super) fn close(&self) {
        for entry in self.entries.lock().values() {
            entry.want.send_replace(false);
        }
    }

    pub(super) async fn ended(&self) {
        let names: Vec<_> = self.entries.lock().keys().cloned().collect();
        for name in names {
            self.until(&name, Entry::is_down).await;
        }
    }

    /// Keep one instance as wanted until it is taken off the list.
    async fn look_after(self: Arc<Self>, name: String, mut want: watch::Receiver<bool>) {
        let mut failures = 0;
        loop {
            if !*want.borrow_and_update() {
                failures = 0;
                self.update(&name, |entry| {
                    entry.state = LocalInstanceState::Stopped;
                });
                if want.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let started = Instant::now();
            let end = match self.run_program(&name, &mut want).await {
                Ok(end) => end,
                Err(error) => End::Broke(error.to_string()),
            };
            self.update(&name, |entry| {
                entry.line = None;
                entry.status = Status::default();
            });
            match end {
                End::Stopped => {}
                End::Again => tracing::info!(instance = %name, "restarting"),
                End::Quit => {
                    tracing::info!(instance = %name, "was shut down");
                    self.update(&name, |entry| {
                        entry.want.send_replace(false);
                    });
                }
                End::Broke(error) => {
                    if started.elapsed() >= STEADY {
                        failures = 0;
                    }
                    let pause = RETRY.get(failures).copied();
                    failures += 1;
                    tracing::error!(instance = %name, %error, again = pause.is_some(), "an instance ended on its own");
                    self.update(&name, |entry| {
                        entry.error = Some(error);
                        entry.state = if pause.is_some() {
                            LocalInstanceState::Starting
                        } else {
                            LocalInstanceState::Failed
                        };
                    });
                    let wait = async {
                        match pause {
                            Some(pause) => tokio::time::sleep(pause).await,
                            None => std::future::pending().await,
                        }
                    };
                    tokio::select! {
                        () = wait => {}
                        changed = want.changed() => {
                            failures = 0;
                            if changed.is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }

    async fn run_program(
        self: &Arc<Self>,
        name: &str,
        want: &mut watch::Receiver<bool>,
    ) -> anyhow::Result<End> {
        self.update(name, |entry| entry.state = LocalInstanceState::Starting);
        let core = self.core()?;
        let port = {
            let (main, name, shared) = (self.clone(), name.to_owned(), Self::shared(&core));
            let (main_name, main_port) = (core.instance().name.clone(), core.instance().port);
            let ports = self.ports(&main_name, main_port);
            let base = LocalAddress::of(&core);
            tokio::task::spawn_blocking(move || main.prepare(&name, &shared, &ports, &base))
                .await??
        };
        drop(core);
        self.update(name, |entry| entry.port = port);
        let mut command = tokio::process::Command::new(&self.launcher.program);
        command
            .args(["--instance", name, "--port", &port.to_string(), "--child"])
            .args(&self.launcher.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // The service manager waits for the main instance only.
        for variable in ["NOTIFY_SOCKET", "WATCHDOG_USEC", "WATCHDOG_PID"] {
            command.env_remove(variable);
        }
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        // A Ctrl-C in a terminal reaches the main instance, which ends the others in order.
        #[cfg(unix)]
        command.process_group(0);
        let mut process = command.spawn()?;
        let words = Text::default();
        if let Some(stderr) = process.stderr.take() {
            let words = words.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(text) = line.strip_prefix("ferroskyd: ") {
                        *words.lock() = Some(text.trim_start_matches("error: ").to_owned());
                    }
                    eprintln!("{line}");
                }
            });
        }
        if let Some((stdin, stdout)) = process.stdin.take().zip(process.stdout.take()) {
            let side = Arc::new(MainSide {
                main: self.clone(),
                name: name.to_owned(),
            });
            let (line, _) = Line::open(stdout, stdin, side);
            self.update(name, |entry| entry.line = Some(line));
        }
        tracing::info!(instance = %name, port, pid = process.id(), "started an instance");
        let status = loop {
            tokio::select! {
                status = process.wait() => break status?,
                changed = want.changed() => {
                    if changed.is_ok() && *want.borrow_and_update() {
                        continue;
                    }
                    // Without the line the instance ends in order.
                    self.update(name, |entry| {
                        entry.line = None;
                        entry.state = LocalInstanceState::Stopping;
                    });
                    if tokio::time::timeout(STOP, process.wait()).await.is_err() {
                        tracing::warn!(instance = %name, "did not end in time and is stopped hard");
                        process.kill().await?;
                    }
                    return Ok(End::Stopped);
                }
            }
        };
        let said = words.lock().take();
        Ok(match status.code() {
            Some(0) => End::Quit,
            Some(code) if code == i32::from(EXIT_RESTART) => End::Again,
            Some(EXIT_ALREADY_RUNNING) => {
                End::Broke(said.unwrap_or_else(|| "it runs already".to_owned()))
            }
            _ => End::Broke(said.unwrap_or_else(|| status.to_string())),
        })
    }

    fn ports(&self, main: &str, port: u16) -> BTreeMap<String, u16> {
        let entries = self.entries.lock();
        let known = entries
            .iter()
            .map(|(name, entry)| (name.clone(), entry.port));
        known
            .chain([(main.to_owned(), port)])
            .filter(|(_, port)| *port != 0)
            .collect()
    }

    /// Bring the files of an instance up to date before it starts; returns its port.
    fn prepare(
        &self,
        name: &str,
        shared: &Shared,
        ports: &BTreeMap<String, u16>,
        address: &LocalAddress,
    ) -> anyhow::Result<u16> {
        let paths = self.launcher.paths(name);
        paths.ensure_dirs()?;
        TokenStore::prepare(&paths.tokens_file, shared.password.clone())?;
        atomic_write(
            &paths.data.join("web.json"),
            &serde_json::to_vec_pretty(&shared.web)?,
        )?;
        if let Some(mut stored) = GroupFile::read(&paths.data)
            && let Some(leader) = &stored.leader_instance
            && let Some(peers) = &mut stored.peers
        {
            let port = match ports.get(leader) {
                Some(port) => *port,
                None => self.launcher.port(leader)?,
            };
            let url = address.url(port);
            if peers.leader.as_ref() != Some(&url) {
                peers.leader = Some(url);
                stored.write(&paths.data)?;
            }
        }
        // A free port stays the same while the main instance runs: followers know it.
        match ports.get(name) {
            Some(port) => Ok(*port),
            None => Ok(self.launcher.port(name)?),
        }
    }

    pub(super) async fn run(
        self: Arc<Self>,
        caller: String,
        command: Command,
    ) -> Result<Value, Refusal> {
        let core = self.core()?;
        let done = |()| Value::Null;
        match command {
            Command::List => {
                let list = self.list(&core).await?;
                serde_json::to_value(list).map_err(Refusal::internal)
            }
            Command::Create(request) => self.create(&core, request).await.map(done),
            Command::Start { name } => self.launch(&core, &name).await.map(done),
            Command::Stop { name, force } => self.stop(&core, &name, force, false).await.map(done),
            Command::Remove { name, force } => self.stop(&core, &name, force, true).await.map(done),
            Command::Access { name, client } => {
                let access = self.access(&core, &name, client).await?;
                serde_json::to_value(access).map_err(Refusal::internal)
            }
            Command::Devices => {
                let instances = self.devices(&core).await?;
                serde_json::to_value(InstanceDevicesDto { instances }).map_err(Refusal::internal)
            }
            Command::Assign { name, kind, device } => {
                self.assign(&core, &name, kind, device).await.map(done)
            }
            Command::Form { request, force } => self.form(&core, request, force).await.map(done),
            Command::Dissolve { force } => self.dissolve(&core, &caller, force).await.map(done),
            Command::Password { hash } => {
                let tokens = core.tokens().clone();
                blocking(move || tokens.adopt_password(Some(hash)).map_err(io::Error::other))
                    .await?;
                self.share();
                Ok(Value::Null)
            }
        }
    }

    async fn list(self: &Arc<Self>, core: &CoreHandle) -> Result<InstancesDto, Refusal> {
        let mut instances = vec![own(core)];
        instances.extend(
            self.entries
                .lock()
                .iter()
                .map(|(name, entry)| LocalInstanceDto {
                    name: name.clone(),
                    port: entry.port,
                    state: entry.state,
                    managed: true,
                    busy: entry.status.busy,
                    role: entry.status.role,
                    group: entry.status.group.clone(),
                    error: entry.error.clone(),
                    ..LocalInstanceDto::default()
                }),
        );
        let main = self.clone();
        let mut instances = blocking(move || {
            for entry in &mut instances {
                if entry.managed && entry.state != LocalInstanceState::Running {
                    // It cannot say itself what it is set up for.
                    if let Some(peers) = main.peers_of(&entry.name) {
                        entry.role = peers.role.instance_role();
                        entry.group = Some(peers.group);
                    }
                }
            }
            let known: BTreeSet<_> = instances.iter().map(|entry| entry.name.clone()).collect();
            for (name, port) in instance::registered(&main.launcher.roots)? {
                let runtime = main.launcher.paths(&name).runtime;
                if !known.contains(&name) && instance::running_pid(&runtime)?.is_some() {
                    instances.push(LocalInstanceDto {
                        name,
                        port,
                        state: LocalInstanceState::Running,
                        ..LocalInstanceDto::default()
                    });
                }
            }
            Ok(instances)
        })
        .await?;
        for entry in &mut instances {
            if entry.managed && entry.port == 0 {
                entry.port = self
                    .launcher
                    .ports
                    .first_guess(&entry.name, &self.launcher.roots);
            }
        }
        Ok(InstancesDto {
            supported: true,
            instances,
        })
    }

    async fn devices(
        self: &Arc<Self>,
        core: &CoreHandle,
    ) -> Result<Vec<DevicesOfInstanceDto>, Refusal> {
        let list = self.list(core).await?.instances;
        let rigs = list.into_iter().map(|instance| async move {
            if instance.main {
                return (instance.name, true, Some(Rig::of(core)));
            }
            let line = self
                .entries
                .lock()
                .get(&instance.name)
                .and_then(|entry| entry.line.clone())
                .filter(|_| instance.state == LocalInstanceState::Running);
            if let Some(line) = line
                && let Ok(Ok(rig)) = tokio::time::timeout(LIVE, line.ask(Question::Devices)).await
                && let Ok(rig) = serde_json::from_value(rig)
            {
                return (instance.name, true, Some(rig));
            }
            let folder = self.launcher.paths(&instance.name).profiles;
            let saved = blocking(move || Ok(ferrosky_profile::read_active(&folder)));
            let saved = saved.await.ok().flatten();
            let rig = saved.map(|profile| Rig::saved(core, &profile));
            let assignable = instance.managed && rests(instance.state);
            (instance.name, assignable, rig)
        });
        let rigs = futures::future::join_all(rigs).await;
        Ok(devices::overview(core, rigs))
    }

    async fn assign(
        &self,
        core: &CoreHandle,
        name: &str,
        kind: DeviceKind,
        device: Option<String>,
    ) -> Result<(), Refusal> {
        if name == core.instance().name {
            return devices::assign(core, kind, device.as_deref());
        }
        // It must not start while its files change.
        let _one = self.changing.lock().await;
        let known = self
            .entries
            .lock()
            .get(name)
            .map(|entry| (entry.state, entry.line.clone()));
        match known {
            Some((LocalInstanceState::Running, Some(line))) => line
                .ask(Question::Assign { kind, device })
                .await
                .map(|_| ()),
            Some((state, _)) if rests(state) => {
                let folder = self.launcher.paths(name).profiles;
                devices::assign_saved(core, folder, kind, device.as_deref()).await
            }
            Some(_) => Err(Refusal::not_running(name)),
            None => {
                let (roots, looked) = (self.launcher.roots.clone(), name.to_owned());
                let known = blocking(move || instance::registered(&roots)).await?;
                if !known.iter().any(|(name, _)| *name == looked) {
                    return Err(Refusal::unknown(name));
                }
                Err(Refusal::new(
                    ProblemCode::InvalidState,
                    "instance-not-managed",
                    format!("the instance {name} was not started by Ferrosky"),
                )
                .with("instance", name))
            }
        }
    }

    async fn create(
        self: &Arc<Self>,
        core: &CoreHandle,
        request: CreateInstanceRequest,
    ) -> Result<(), Refusal> {
        let name = request.name;
        instance::validate_name(&name).map_err(|error| {
            Refusal::new(
                ProblemCode::ValidationFailed,
                "instance-name-invalid",
                error,
            )
        })?;
        let _one = self.changing.lock().await;
        let taken = || {
            Refusal::new(
                ProblemCode::InvalidState,
                "instance-exists",
                format!("there is an instance {name} already"),
            )
            .with("instance", &name)
        };
        if name == core.instance().name || self.entries.lock().contains_key(&name) {
            return Err(taken());
        }
        let runtime = self.launcher.paths(&name).runtime;
        if blocking(move || instance::running_pid(&runtime))
            .await?
            .is_some()
        {
            return Err(taken());
        }
        let profile = core.profiles().active();
        let mcp = core.paths().data.join("mcp.json");
        let (main, seeded) = (self.clone(), name.clone());
        blocking(move || main.seed(&seeded, &profile, &mcp)).await?;
        let entry = Entry::new(true);
        let want = entry.want.subscribe();
        self.entries.lock().insert(name.clone(), entry);
        tokio::spawn(self.clone().look_after(name, want));
        self.store().await
    }

    /// The files of a new instance: the settings of the main one without its equipment. An
    /// instance that existed before keeps its own.
    fn seed(&self, name: &str, profile: &Profile, mcp: &Path) -> io::Result<()> {
        let paths = self.launcher.paths(name);
        paths.ensure_dirs()?;
        let file = self.launcher.config_file(name);
        if !file.exists()
            && let Some(text) = readable(&self.launcher.config_file)?
        {
            let mut table: toml::Table = toml::from_str(&text).map_err(io::Error::other)?;
            table.remove("peers");
            if let Some(api) = table.get_mut("api").and_then(toml::Value::as_table_mut) {
                api.remove("port");
                // It counts from the directory of the file it is in.
                for key in ["staticDir", "static_dir"] {
                    if let Some(toml::Value::String(dir)) = api.get_mut(key)
                        && let Some(base) = self.launcher.config_file.parent()
                    {
                        *dir = base.join(&*dir).to_string_lossy().into_owned();
                    }
                }
            }
            if let Some(indi) = table.get_mut("indi").and_then(toml::Value::as_table_mut) {
                // The main instance runs the server; this one connects to it.
                indi.remove("managed");
            }
            let text = toml::to_string_pretty(&table).map_err(io::Error::other)?;
            atomic_write(&file, text.as_bytes())?;
        }
        if std::fs::read_dir(&paths.profiles)?.next().is_none() {
            let mut profile = profile.clone();
            profile.id = Uuid::now_v7();
            name.clone_into(&mut profile.name);
            profile.settings.devices = DeviceSelections::default();
            // The defaults of a first start choose the simulated camera.
            profile.settings.devices.camera = DeviceSelection::default();
            profile.settings.polar_adjuster = ferrosky_profile::Settings::default().polar_adjuster;
            if let Some(indi) = &mut profile.settings.indi_server
                && indi.mode == IndiMode::Managed
            {
                indi.mode = IndiMode::Remote;
                indi.drivers.clear();
                indi.ports.clear();
            }
            atomic_write(
                &paths.profiles.join(format!("{}.json", profile.id)),
                &serde_json::to_vec_pretty(&profile)?,
            )?;
        }
        let own = paths.data.join("mcp.json");
        if mcp.is_file() && !own.exists() {
            std::fs::copy(mcp, own)?;
        }
        Ok(())
    }

    /// Refuse a name that cannot be started and stopped here.
    fn managed(&self, core: &CoreHandle, name: &str) -> Result<(), Refusal> {
        if self.entries.lock().contains_key(name) {
            return Ok(());
        }
        if name == core.instance().name {
            return Err(Refusal::new(
                ProblemCode::InvalidState,
                "instance-main",
                "the main instance keeps the others running",
            )
            .with("instance", name));
        }
        Err(Refusal::unknown(name))
    }

    async fn launch(&self, core: &CoreHandle, name: &str) -> Result<(), Refusal> {
        self.managed(core, name)?;
        let _one = self.changing.lock().await;
        self.update(name, |entry| entry.wanted(true));
        self.store().await
    }

    async fn stop(
        self: &Arc<Self>,
        core: &CoreHandle,
        name: &str,
        force: bool,
        remove: bool,
    ) -> Result<(), Refusal> {
        self.managed(core, name)?;
        let one = self.changing.clone().lock_owned().await;
        if remove {
            let (main, looked) = (self.clone(), name.to_owned());
            if blocking(move || Ok(main.peers_of(&looked)))
                .await?
                .is_some()
            {
                return Err(Refusal::new(
                    ProblemCode::InvalidState,
                    "instance-in-group",
                    format!("the instance {name} belongs to a group"),
                )
                .with("instance", name));
            }
        }
        if !force
            && self
                .busy(Some(&BTreeSet::from([name.to_owned()])))
                .is_some()
        {
            return Err(Refusal::busy(name));
        }
        let (main, target) = (self.clone(), name.to_owned());
        after_the_answer(async move {
            let _one = one;
            main.update(&target, |entry| {
                entry.enabled = false;
                entry.want.send_replace(false);
            });
            main.until(&target, Entry::is_down).await;
            if remove {
                main.entries.lock().remove(&target);
            }
            main.store().await
        });
        Ok(())
    }

    async fn access(
        &self,
        core: &CoreHandle,
        name: &str,
        client: String,
    ) -> Result<InstanceAccessDto, Refusal> {
        if name == core.instance().name {
            return Ok(InstanceAccessDto {
                port: core.instance().port,
                client: Some(admit(core, client).await?),
            });
        }
        let known = self
            .entries
            .lock()
            .get(name)
            .map(|entry| (entry.state, entry.port, entry.line.clone()));
        let Some((state, port, line)) = known else {
            let (roots, looked) = (self.launcher.roots.clone(), name.to_owned());
            let port = blocking(move || {
                let runs = instance::running_pid(&roots.paths(&looked).runtime)?.is_some();
                Ok(instance::port_for(&looked, &roots).filter(|_| runs))
            })
            .await?;
            return Ok(InstanceAccessDto {
                port: port.ok_or_else(|| Refusal::unknown(name))?,
                client: None,
            });
        };
        let line = line
            .filter(|_| state == LocalInstanceState::Running)
            .ok_or_else(|| Refusal::not_running(name))?;
        let client = line.ask(Question::Access { client }).await?;
        let client: PairedClientDto = serde_json::from_value(client).map_err(Refusal::internal)?;
        Ok(InstanceAccessDto {
            port,
            client: Some(client),
        })
    }

    /// The group an instance is set up for, read from its files.
    fn peers_of(&self, name: &str) -> Option<PeersConfig> {
        let data = self.launcher.paths(name).data;
        if let Some(stored) = GroupFile::read(&data) {
            return stored.peers;
        }
        config::load(Some(&self.launcher.config_file(name)))
            .ok()?
            .peers
    }

    /// The group of the main instance and of every managed one.
    async fn groups(
        self: &Arc<Self>,
        core: &CoreHandle,
    ) -> Result<BTreeMap<String, Option<PeersConfig>>, Refusal> {
        let own = core.instance().name.clone();
        let configured = core.config().peers.clone();
        let names: Vec<_> = self.entries.lock().keys().cloned().collect();
        let main = self.clone();
        blocking(move || {
            let data = main.launcher.paths(&own).data;
            let mine = match GroupFile::read(&data) {
                Some(stored) => stored.peers,
                None => configured,
            };
            let others = names.into_iter().map(|name| {
                let peers = main.peers_of(&name);
                (name, peers)
            });
            Ok(others.chain([(own, mine)]).collect())
        })
        .await
    }

    /// Refuse to restart working instances. The main one takes all others along.
    fn may_restart(
        &self,
        core: &CoreHandle,
        names: &BTreeSet<String>,
        force: bool,
    ) -> Result<(), Refusal> {
        if force {
            return Ok(());
        }
        let own = &core.instance().name;
        let all = names.contains(own);
        if all && core.own_work().is_some() {
            return Err(Refusal::busy(own));
        }
        match self.busy((!all).then_some(names)) {
            Some(name) => Err(Refusal::busy(&name)),
            None => Ok(()),
        }
    }

    async fn form(
        self: &Arc<Self>,
        core: &CoreHandle,
        request: GroupRequest,
        force: bool,
    ) -> Result<(), Refusal> {
        let one = self.changing.clone().lock_owned().await;
        let groups = self.groups(core).await?;
        let followers: BTreeSet<_> = request.followers.iter().cloned().collect();
        for name in followers.iter().chain([&request.leader]) {
            if !groups.contains_key(name) {
                return Err(Refusal::unknown(name));
            }
        }
        if followers.contains(&request.leader) || followers.len() != request.followers.len() {
            return Err(invalid("an instance is named twice"));
        }
        let mut leader = groups[&request.leader]
            .clone()
            .filter(|peers| peers.role == PeerRole::Leader)
            .unwrap_or_default();
        leader.group.clone_from(&request.name);
        leader.expected = request
            .followers
            .iter()
            .chain(&request.remote)
            .cloned()
            .collect();
        group::apply_rules(&mut leader, request.rules);
        leader.validate(&request.leader).map_err(invalid)?;

        let mut touched: BTreeSet<_> = followers.clone();
        touched.insert(request.leader.clone());
        let old: BTreeSet<_> = touched
            .iter()
            .filter_map(|name| groups[name].as_ref())
            .map(|peers| peers.group.clone())
            .chain([request.name.clone()])
            .collect();
        for (name, peers) in &groups {
            if peers
                .as_ref()
                .is_some_and(|peers| old.contains(&peers.group))
            {
                touched.insert(name.clone());
            }
        }
        self.may_restart(core, &touched, force)?;

        let mut plan = BTreeMap::new();
        for name in &touched {
            let peers = if *name == request.leader {
                Some(leader.clone())
            } else if followers.contains(name) {
                Some(PeersConfig {
                    name: None,
                    role: PeerRole::Follower,
                    leader_rules: true,
                    expected: Vec::new(),
                    mount: groups[name]
                        .as_ref()
                        .map_or(FollowerMount::Peer, |peers| peers.mount),
                    ..leader.clone()
                })
            } else {
                None
            };
            plan.insert(name.clone(), peers);
        }
        self.apply(core, one, plan, Some((request.leader, request.remote)));
        Ok(())
    }

    async fn dissolve(
        self: &Arc<Self>,
        core: &CoreHandle,
        caller: &str,
        force: bool,
    ) -> Result<(), Refusal> {
        let one = self.changing.clone().lock_owned().await;
        let groups = self.groups(core).await?;
        let Some(Some(own)) = groups.get(caller) else {
            return Ok(());
        };
        let touched: BTreeSet<_> = groups
            .iter()
            .filter(|(_, peers)| peers.as_ref().is_some_and(|peers| peers.group == own.group))
            .map(|(name, _)| name.clone())
            .collect();
        self.may_restart(core, &touched, force)?;
        let plan = touched.into_iter().map(|name| (name, None)).collect();
        self.apply(core, one, plan, None);
        Ok(())
    }

    /// Stop the instances of `plan`, change their files and start them again, after the answer.
    fn apply(
        self: &Arc<Self>,
        core: &CoreHandle,
        one: tokio::sync::OwnedMutexGuard<()>,
        plan: BTreeMap<String, Option<PeersConfig>>,
        leader: Option<(String, Vec<String>)>,
    ) {
        let (main, core) = (self.clone(), core.clone());
        after_the_answer(async move {
            let _one = one;
            let own = core.instance().name.clone();
            for name in plan.keys() {
                main.update(name, |entry| {
                    entry.want.send_replace(false);
                });
            }
            for name in plan.keys() {
                main.until(name, Entry::is_down).await;
            }
            let member: Vec<_> = plan
                .iter()
                .filter(|(_, peers)| peers.is_some())
                .map(|(name, _)| name.clone())
                .collect();
            let restart = plan.contains_key(&own);
            let result = {
                let (main, tokens) = (main.clone(), core.tokens().clone());
                let own = own.clone();
                let base = LocalAddress::of(&core).url(core.instance().port);
                blocking(move || {
                    main.write_groups(plan, leader.as_ref(), &own, &tokens, &base)
                        .map_err(io::Error::other)
                })
                .await
            };
            let names: Vec<_> = main.entries.lock().keys().cloned().collect();
            for name in names {
                main.update(&name, |entry| {
                    entry.enabled |= member.contains(&name);
                    // The main instance starts them after its own restart.
                    if entry.enabled && !restart {
                        entry.wanted(true);
                    }
                });
            }
            main.store().await?;
            if restart && let Err(error) = core.request_restart() {
                tracing::debug!(%error, "the daemon ends already");
            }
            result
        });
    }

    fn write_groups(
        &self,
        plan: BTreeMap<String, Option<PeersConfig>>,
        leader: Option<&(String, Vec<String>)>,
        own: &str,
        tokens: &TokenStore,
        url: &str,
    ) -> anyhow::Result<()> {
        let mut keys = BTreeMap::new();
        for name in plan.keys() {
            let (leads, remote) = match leader {
                Some((leader, remote)) if leader == name => (true, remote.as_slice()),
                _ => (false, &[][..]),
            };
            let opened;
            let store = if name == own {
                tokens
            } else {
                let file = self.launcher.paths(name).tokens_file;
                TokenStore::prepare(&file, None)?;
                opened = TokenStore::open(&file)?.0;
                &opened
            };
            // Whoever is not in the group any more loses the key to it.
            store.revoke_peers(remote)?;
            if leads {
                for follower in plan
                    .iter()
                    .filter(|(other, peers)| *other != name && peers.is_some())
                    .map(|(follower, _)| follower)
                {
                    let key = store.replace(&format!("peer-{follower}"), Scope::Control)?;
                    keys.insert(follower.clone(), key);
                }
            }
        }
        for (name, peers) in plan {
            let data = self.launcher.paths(&name).data;
            let mut stored = GroupFile::read(&data).unwrap_or_default();
            stored.leader_instance = None;
            stored.peers = peers.map(|mut peers| {
                if peers.role == PeerRole::Follower {
                    stored.leader_instance = leader.map(|(leader, _)| leader.clone());
                    // Looked up again before every start.
                    peers.leader = Some(url.to_owned());
                    peers.token = keys.remove(&name);
                }
                peers
            });
            stored.write(&data)?;
        }
        Ok(())
    }
}

impl Ports {
    /// The port an instance that never ran in this session will get.
    fn first_guess(self, name: &str, roots: &Roots) -> u16 {
        let slot = || {
            instance::port_for(name, roots).map(|port| port.saturating_sub(config::DEFAULT_PORT))
        };
        match self {
            Self::Standard => slot().map_or(0, |slot| config::DEFAULT_PORT.saturating_add(slot)),
            Self::From(port) => slot().map_or(0, |slot| port.saturating_add(slot)),
            Self::Free => 0,
        }
    }
}

impl Entry {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            want: watch::Sender::new(enabled),
            state: if enabled {
                LocalInstanceState::Starting
            } else {
                LocalInstanceState::Stopped
            },
            port: 0,
            status: Status::default(),
            error: None,
            line: None,
        }
    }

    fn wanted(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.error = None;
        if self.is_down() && enabled {
            self.state = LocalInstanceState::Starting;
        }
        self.want.send_replace(enabled);
    }

    fn is_down(&self) -> bool {
        matches!(
            self.state,
            LocalInstanceState::Stopped | LocalInstanceState::Failed
        )
    }
}

/// How an instance on this computer reaches another one.
struct LocalAddress {
    scheme: &'static str,
    ip: IpAddr,
}

impl LocalAddress {
    fn of(core: &CoreHandle) -> Self {
        let config = core.config();
        let bind = &config.security.bind;
        Self {
            scheme: if config.api.tls.is_some() {
                "https"
            } else {
                "http"
            },
            ip: bind
                .iter()
                .find(|ip| ip.is_loopback())
                .or_else(|| bind.iter().find(|ip| !ip.is_unspecified()))
                .copied()
                .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        }
    }

    fn url(&self, port: u16) -> String {
        format!("{}://{}", self.scheme, SocketAddr::new(self.ip, port))
    }
}

fn readable(file: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(Refusal::internal)?
        .map_err(Refusal::internal)
}

/// The caller may be among the instances that stop now, and would never get its answer.
fn after_the_answer(work: impl Future<Output = Result<(), Refusal>> + Send + 'static) {
    tokio::spawn(async move {
        tokio::time::sleep(group::ANSWER_FIRST).await;
        if let Err(error) = work.await {
            tracing::error!(%error, "could not change the instances");
        }
    });
}

/// What the main instance does with the messages of a child.
struct MainSide {
    main: Arc<Main>,
    name: String,
}

impl Side for MainSide {
    fn answer(self: Arc<Self>, question: Question) -> BoxFuture<'static, Result<Value, Refusal>> {
        Box::pin(async move {
            match question {
                Question::Main { command } => {
                    self.main.clone().run(self.name.clone(), command).await
                }
                Question::Access { .. } | Question::Devices | Question::Assign { .. } => {
                    Err(Refusal::unsupported())
                }
            }
        })
    }

    fn status(&self, status: Status) {
        self.main.update(&self.name, |entry| {
            if entry.state == LocalInstanceState::Starting {
                entry.state = LocalInstanceState::Running;
                entry.error = None;
            }
            entry.port = status.port;
            entry.status = status;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launcher(root: &Path) -> Launcher {
        let roots = Roots::under(root);
        Launcher {
            program: PathBuf::from("ferroskyd"),
            args: Vec::new(),
            config_file: roots.paths("default").config_file,
            config_roots: roots.clone(),
            roots,
            ports: Ports::From(8000),
        }
    }

    #[test]
    fn a_new_instance_takes_the_settings_but_not_the_equipment() {
        let dir = tempfile::tempdir().unwrap();
        let main = Main::open(launcher(dir.path()), dir.path());
        atomic_write(
            &main.launcher.config_file,
            b"[api]\nport = 8000\n[security]\nbind = [\"127.0.0.1\"]\n[peers]\ngroup = \"x\"\n",
        )
        .unwrap();
        let store = ferrosky_profile::ProfileStore::open(
            &dir.path().join("p"),
            Arc::new(ferrosky_core::clock::SystemClock),
        )
        .unwrap();
        let id = store.active().id;
        store
            .update_settings(id, |settings| {
                settings.site.latitude_deg = 47.5;
                settings.devices.camera.device_id = Some("sdk-asi:1".to_owned());
                settings.indi_server = Some(ferrosky_profile::settings::IndiServerSettings {
                    mode: IndiMode::Managed,
                    host: "127.0.0.1".to_owned(),
                    port: 7624,
                    drivers: vec!["indi_asi_ccd".to_owned()],
                    ports: BTreeMap::new(),
                });
            })
            .unwrap();
        main.seed("rig2", &store.active(), &dir.path().join("none"))
            .unwrap();

        let config = config::load(Some(&main.launcher.config_file("rig2"))).unwrap();
        assert!(config.peers.is_none() && config.api.explicit_port().is_none());
        assert_eq!(config.security.bind, [IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        let profiles = || {
            ferrosky_profile::ProfileStore::open(
                &main.launcher.paths("rig2").profiles,
                Arc::new(ferrosky_core::clock::SystemClock),
            )
            .unwrap()
        };
        let own = profiles().active();
        assert_eq!(own.name, "rig2");
        assert!((own.settings.site.latitude_deg - 47.5).abs() < 1e-9);
        assert_eq!(own.settings.devices.camera.device_id, None);
        let indi = own.settings.indi_server.as_ref().unwrap();
        assert!(indi.mode == IndiMode::Remote && indi.drivers.is_empty());

        // Taken off the list and created again, it still knows its settings.
        profiles().rename(own.id, Some("wide field"), None).unwrap();
        main.seed("rig2", &store.active(), &dir.path().join("none"))
            .unwrap();
        assert_eq!(profiles().list().len(), 1);
    }

    #[test]
    fn a_group_gives_every_follower_a_key_of_the_leader() {
        use ferrosky_proto::auth::TokenVerifier as _;

        let dir = tempfile::tempdir().unwrap();
        let main = Main::open(launcher(dir.path()), dir.path());
        let own = TokenStore::open(&dir.path().join("own.toml")).unwrap().0;
        let leader = PeersConfig {
            group: "obs".to_owned(),
            expected: vec!["b".to_owned(), "far".to_owned()],
            ..PeersConfig::default()
        };
        let follower = PeersConfig {
            group: "obs".to_owned(),
            role: PeerRole::Follower,
            ..PeersConfig::default()
        };
        let far = own.create("peer-far", Scope::Control, None).unwrap();
        let gone = own.create("peer-gone", Scope::Control, None).unwrap();
        let plan = BTreeMap::from([
            ("default".to_owned(), Some(leader)),
            ("b".to_owned(), Some(follower)),
            ("c".to_owned(), None),
        ]);
        main.write_groups(
            plan,
            Some(&("default".to_owned(), vec!["far".to_owned()])),
            "default",
            &own,
            "http://127.0.0.1:8000",
        )
        .unwrap();
        let read = |name: &str| GroupFile::read(&main.launcher.paths(name).data).unwrap();
        let b = read("b");
        assert_eq!(b.leader_instance.as_deref(), Some("default"));
        let peers = b.peers.unwrap();
        peers.validate("b").unwrap();
        let key = own.verify(peers.token.as_deref().unwrap()).unwrap();
        assert_eq!((key.name.as_str(), key.scope), ("peer-b", Scope::Control));
        assert!(read("c").peers.is_none());
        assert!(own.verify(&far).is_some() && own.verify(&gone).is_none());

        // A port that has changed reaches the follower before it starts.
        let ports = BTreeMap::from([("default".to_owned(), 9000), ("b".to_owned(), 9001)]);
        let address = LocalAddress {
            scheme: "http",
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let port = main
            .prepare("b", &Shared::default(), &ports, &address)
            .unwrap();
        assert_eq!(port, 9001);
        assert_eq!(
            read("b").peers.unwrap().leader.as_deref(),
            Some("http://127.0.0.1:9000")
        );
    }
}
