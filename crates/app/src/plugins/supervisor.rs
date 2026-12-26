// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plugin process supervisor (T165).
//!
//! One task per plugin owns its process. It spawns the entry executable in its own process group
//! (Unix) or job object with kill-on-close (Windows), so the plugin dies with the daemon; waits for
//! the channel handshake; watches the heartbeat; restarts a crashed plugin after 1 s, 5 s and
//! 30 s; and gives up with state `failed` after three crashes within ten minutes. Stopping sends
//! `shutdown` on the channel and kills the process after the grace period (7 s).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::bus::Emitter;
use ferrosky_plugin_meta::PluginManifest;
use ferrosky_proto::plugin::{
    DaemonMessage, Health, PluginLogStream, PluginMessage, PluginRunState, PluginStateEvent,
    Register, Shutdown,
};
use parking_lot::{Mutex, RwLock};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::channel::{self, Channel, ChannelError, Expected, Listener};
use super::logs::{EventLimiter, LogSink, log_path, pump};
use super::store::GrantedPermissions;
use super::streams::FrameStreams;
use super::{PluginEvent, PluginHostOptions, PluginTokens};

/// Shared environment of all supervisors of one host.
pub(crate) struct SupervisorEnv {
    pub instance: String,
    pub runtime_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub plugin_data_root: PathBuf,
    pub api_url: String,
    /// Certificate of the API, which the plugin trusts.
    pub certificate: Option<PathBuf>,
    pub events: Emitter<PluginEvent>,
    pub options: PluginHostOptions,
    pub tokens: RwLock<Option<Arc<dyn PluginTokens>>>,
    /// Source of the plugin settings.
    pub profiles: RwLock<Option<Arc<ferrosky_profile::ProfileStore>>>,
    /// Where a change of settings by a plugin is announced.
    pub profile_events: RwLock<Option<Emitter<crate::events::ProfileEvent>>>,
    /// Cameras for frame streams.
    pub cameras: RwLock<Option<super::CameraSource>>,
    /// Runs the frame streams.
    pub jobs: crate::jobs::JobManager,
}

/// What to run.
#[derive(Clone)]
pub(crate) struct LaunchSpec {
    pub version: String,
    pub dir: PathBuf,
    pub entry: PathBuf,
    pub manifest: Arc<PluginManifest>,
    pub granted: GrantedPermissions,
}

enum Command {
    Start(Box<LaunchSpec>, oneshot::Sender<()>),
    Stop(oneshot::Sender<()>),
}

/// State shared between the supervisor task and its handle.
struct Shared {
    status: watch::Sender<PluginStateEvent>,
    channel: Mutex<Option<Arc<Channel>>>,
    registered: Mutex<Option<Register>>,
    health: Mutex<Option<Health>>,
    events: Emitter<PluginEvent>,
}

impl Shared {
    fn update(&self, f: impl FnOnce(&mut PluginStateEvent)) {
        let mut changed = false;
        self.status.send_if_modified(|s| {
            let before = s.clone();
            f(s);
            changed = *s != before;
            changed
        });
        if changed {
            self.events
                .emit(PluginEvent::State(self.status.borrow().clone()));
        }
    }
}

/// Handle of one plugin's supervisor task.
pub(crate) struct Supervisor {
    cmd: mpsc::Sender<Command>,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

impl Supervisor {
    /// Start the (idle) supervisor task of plugin `id`.
    pub(crate) fn new(id: &str, env: Arc<SupervisorEnv>) -> Self {
        let (status, _) = watch::channel(PluginStateEvent {
            id: id.to_owned(),
            state: PluginRunState::Stopped,
            version: None,
            pid: None,
            crashes: 0,
            restart_in_ms: None,
            error: None,
        });
        let shared = Arc::new(Shared {
            status,
            channel: Mutex::new(None),
            registered: Mutex::new(None),
            health: Mutex::new(None),
            events: env.events.clone(),
        });
        let (cmd, rx) = mpsc::channel(8);
        let task = tokio::spawn(runner(id.to_owned(), env, shared.clone(), rx));
        Self { cmd, shared, task }
    }

    /// Ask the supervisor to run `spec` (restarting a running plugin with it). Returns once the
    /// command was taken; follow the state for the outcome.
    pub(crate) async fn start(&self, spec: LaunchSpec) {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd
            .send(Command::Start(Box::new(spec), tx))
            .await
            .is_ok()
        {
            let _ = rx.await;
        }
    }

    /// Stop the plugin; returns after the process has exited (or was killed).
    pub(crate) async fn stop(&self) {
        let (tx, rx) = oneshot::channel();
        if self.cmd.send(Command::Stop(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// Current state.
    pub(crate) fn status(&self) -> PluginStateEvent {
        self.shared.status.borrow().clone()
    }

    /// Watch the state.
    pub(crate) fn subscribe(&self) -> watch::Receiver<PluginStateEvent> {
        self.shared.status.subscribe()
    }

    /// The channel while the plugin runs.
    pub(crate) fn channel(&self) -> Option<Arc<Channel>> {
        self.shared.channel.lock().clone()
    }

    /// Extensions from the plugin's last `register`.
    pub(crate) fn registered(&self) -> Option<Register> {
        self.channel()
            .and_then(|c| c.registered())
            .or_else(|| self.shared.registered.lock().clone())
    }

    /// The plugin's last health report.
    pub(crate) fn health(&self) -> Option<Health> {
        self.shared.health.lock().clone()
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        // Dropping the task drops the child handle, which kills the process.
        self.task.abort();
    }
}

/// How one run of the process ended.
enum RunEnd {
    /// Stopped on request; acknowledge when done.
    Stopped(Option<oneshot::Sender<()>>),
    /// Restart with a new spec (an update or rollback while running).
    Replace(Box<LaunchSpec>, oneshot::Sender<()>),
    /// Crashed, closed the channel or missed heartbeats.
    Crashed(String),
    /// The handshake was refused (permanent: protocol or identity mismatch).
    Refused(String),
    /// The command channel closed (host dropped).
    Gone,
}

#[allow(clippy::too_many_lines)] // One state machine: idle, run, crash bookkeeping, backoff.
async fn runner(
    id: String,
    env: Arc<SupervisorEnv>,
    shared: Arc<Shared>,
    mut rx: mpsc::Receiver<Command>,
) {
    let opts = env.options.clone();
    let sink = LogSink::open(
        log_path(&env.logs_dir, &id),
        opts.log_max_bytes,
        opts.log_keep,
    );
    let limiter = Arc::new(EventLimiter::new(opts.log_events_per_s));
    let mut pending: Option<(Box<LaunchSpec>, oneshot::Sender<()>)> = None;
    'idle: loop {
        let (spec, ack) = if let Some(p) = pending.take() {
            p
        } else {
            loop {
                match rx.recv().await {
                    None => return,
                    Some(Command::Start(spec, ack)) => break (spec, ack),
                    Some(Command::Stop(ack)) => {
                        shared.update(|s| {
                            if s.state != PluginRunState::Failed {
                                s.state = PluginRunState::Stopped;
                            }
                            s.restart_in_ms = None;
                        });
                        let _ = ack.send(());
                    }
                }
            }
        };
        let mut window: VecDeque<Instant> = VecDeque::new();
        let mut streak = 0usize;
        shared.update(|s| {
            s.state = PluginRunState::Starting;
            s.version = Some(spec.version.clone());
            s.crashes = 0;
            s.error = None;
        });
        // Acknowledge after the reset, so the caller sees `starting` (not a stale `failed`).
        let _ = ack.send(());
        loop {
            shared.update(|s| {
                s.state = PluginRunState::Starting;
                s.version = Some(spec.version.clone());
                s.restart_in_ms = None;
            });
            let started = Instant::now();
            let end = run_once(&id, &env, &shared, &spec, &sink, &limiter, &mut rx).await;
            *shared.channel.lock() = None;
            if let Some(tokens) = env.tokens.read().clone() {
                tokens.revoke(&id);
            }
            match end {
                RunEnd::Gone => return,
                RunEnd::Stopped(ack) => {
                    shared.update(|s| {
                        s.state = PluginRunState::Stopped;
                        s.pid = None;
                    });
                    sink.line("daemon", "stopped");
                    if let Some(ack) = ack {
                        let _ = ack.send(());
                    }
                    continue 'idle;
                }
                RunEnd::Replace(next, ack) => {
                    shared.update(|s| s.pid = None);
                    pending = Some((next, ack));
                    continue 'idle;
                }
                RunEnd::Refused(error) => {
                    sink.line("daemon", &format!("handshake refused: {error}"));
                    tracing::warn!(plugin = %id, %error, "plugin handshake refused");
                    shared.update(|s| {
                        s.state = PluginRunState::Failed;
                        s.pid = None;
                        s.error = Some(error);
                    });
                    continue 'idle;
                }
                RunEnd::Crashed(error) => {
                    sink.line("daemon", &format!("crashed: {error}"));
                    let now = Instant::now();
                    if now.duration_since(started) >= opts.crash_window {
                        streak = 0;
                    }
                    streak += 1;
                    window.push_back(now);
                    while window
                        .front()
                        .is_some_and(|t| now.duration_since(*t) > opts.crash_window)
                    {
                        window.pop_front();
                    }
                    let crashes = u32::try_from(window.len()).unwrap_or(u32::MAX);
                    if window.len() >= opts.max_crashes {
                        tracing::error!(plugin = %id, %error, crashes, "plugin failed after repeated crashes");
                        shared.update(|s| {
                            s.state = PluginRunState::Failed;
                            s.pid = None;
                            s.crashes = crashes;
                            s.error = Some(error);
                        });
                        continue 'idle;
                    }
                    let delay =
                        opts.restart_delays[(streak - 1).min(opts.restart_delays.len() - 1)];
                    tracing::warn!(plugin = %id, %error, delay_ms = delay.as_millis(), "plugin crashed; restarting");
                    shared.update(|s| {
                        s.state = PluginRunState::Starting;
                        s.pid = None;
                        s.crashes = crashes;
                        s.error = Some(error);
                        s.restart_in_ms =
                            Some(u64::try_from(delay.as_millis()).unwrap_or(u64::MAX));
                    });
                    tokio::select! {
                        () = tokio::time::sleep(delay) => {}
                        cmd = rx.recv() => match cmd {
                            None => return,
                            Some(Command::Stop(ack)) => {
                                shared.update(|s| {
                                    s.state = PluginRunState::Stopped;
                                    s.restart_in_ms = None;
                                });
                                let _ = ack.send(());
                                continue 'idle;
                            }
                            Some(Command::Start(next, ack)) => {
                                pending = Some((next, ack));
                                continue 'idle;
                            }
                        },
                    }
                }
            }
            // The loop restarts the same spec after a crash.
        }
    }
}

/// A child process owned by a waiter task; dropping the handle kills it.
struct ChildHandle {
    pid: Option<u32>,
    kill: Option<oneshot::Sender<()>>,
    exit: watch::Receiver<Option<String>>,
}

impl ChildHandle {
    fn new(mut child: Box<dyn ChildWrapper>) -> Self {
        let pid = child.id();
        let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
        let (exit_tx, exit_rx) = watch::channel(None);
        tokio::spawn(async move {
            let waited = tokio::select! {
                status = child.wait() => Some(status),
                _ = &mut kill_rx => None,
            };
            let status = if let Some(status) = waited {
                status
            } else {
                let _ = Box::into_pin(child.kill()).await;
                child.wait().await
            };
            let text = match status {
                Ok(s) => s.to_string(),
                Err(e) => format!("wait failed: {e}"),
            };
            let _ = exit_tx.send(Some(text));
        });
        Self {
            pid,
            kill: Some(kill_tx),
            exit: exit_rx,
        }
    }

    /// Completes with the exit description.
    async fn exited(&mut self) -> String {
        match self.exit.wait_for(Option::is_some).await {
            Ok(v) => v.clone().unwrap_or_default(),
            Err(_) => "the process waiter ended".to_owned(),
        }
    }

    /// Kill (process group / job object) and wait for the exit.
    async fn kill(&mut self) -> String {
        if let Some(k) = self.kill.take() {
            let _ = k.send(());
        }
        self.exited().await
    }
}

fn spawn_child(
    id: &str,
    env: &SupervisorEnv,
    spec: &LaunchSpec,
    address: &str,
    token: Option<&str>,
) -> std::io::Result<Box<dyn ChildWrapper>> {
    let data = env.plugin_data_root.join(id);
    std::fs::create_dir_all(&data)?;
    let mut cmd = CommandWrap::with_new(&spec.entry, |c| {
        c.current_dir(&spec.dir)
            .env("FERROSKY_URL", &env.api_url)
            .env("FERROSKY_TOKEN", token.unwrap_or_default())
            .env("FERROSKY_PLUGIN_ID", id)
            .env("FERROSKY_PLUGIN_CHANNEL", address)
            .env("FERROSKY_PLUGIN_DATA", &data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(certificate) = &env.certificate {
            c.env("FERROSKY_CERTIFICATE", certificate);
        }
    });
    #[cfg(unix)]
    cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
    #[cfg(windows)]
    cmd.wrap(process_wrap::tokio::JobObject);
    cmd.wrap(KillOnDrop);
    cmd.spawn()
}

#[allow(clippy::too_many_lines)] // One linear lifecycle: spawn, handshake, supervise, stop.
async fn run_once(
    id: &str,
    env: &Arc<SupervisorEnv>,
    shared: &Arc<Shared>,
    spec: &LaunchSpec,
    sink: &LogSink,
    limiter: &Arc<EventLimiter>,
    rx: &mut mpsc::Receiver<Command>,
) -> RunEnd {
    let opts = &env.options;
    let address = channel::address(&env.runtime_dir, &env.instance, id);
    let listener = match Listener::bind(&address) {
        Ok(l) => l,
        Err(e) => return RunEnd::Crashed(format!("cannot open the plugin channel: {e}")),
    };
    let token = env
        .tokens
        .read()
        .clone()
        .and_then(|t| t.mint(id, &spec.manifest, &spec.granted));
    // Spawning a process blocks briefly; keep it off the async workers.
    let spawned = {
        let env = env.clone();
        let spec = spec.clone();
        let id = id.to_owned();
        let address = address.clone();
        tokio::task::spawn_blocking(move || {
            spawn_child(&id, &env, &spec, &address, token.as_deref())
        })
        .await
    };
    let mut child = match spawned {
        Ok(Ok(mut child)) => {
            let out = child.stdout().take();
            let err = child.stderr().take();
            if let Some(out) = out {
                tokio::spawn(pump(
                    tokio::io::BufReader::new(out),
                    PluginLogStream::Stdout,
                    id.to_owned(),
                    sink.clone(),
                    limiter.clone(),
                    env.events.clone(),
                ));
            }
            if let Some(err) = err {
                tokio::spawn(pump(
                    tokio::io::BufReader::new(err),
                    PluginLogStream::Stderr,
                    id.to_owned(),
                    sink.clone(),
                    limiter.clone(),
                    env.events.clone(),
                ));
            }
            ChildHandle::new(child)
        }
        Ok(Err(e)) => {
            return RunEnd::Crashed(format!("cannot start {}: {e}", spec.entry.display()));
        }
        Err(e) => return RunEnd::Crashed(format!("cannot start the plugin: {e}")),
    };
    sink.line(
        "daemon",
        &format!("started {} pid {:?}", spec.version, child.pid),
    );
    shared.update(|s| s.pid = child.pid);

    // Wait for the connection and the handshake, or the process exit, or a command.
    let expected = Expected {
        id,
        version: &spec.version,
        heartbeat: opts.heartbeat,
    };
    let connect = async {
        let mut stream = tokio::time::timeout(opts.hello_timeout, listener.accept())
            .await
            .map_err(|_| ChannelError::Timeout)??;
        channel::handshake(&mut stream, &expected, opts.hello_timeout)
            .await
            .map(|_| stream)
    };
    tokio::pin!(connect);
    let stream = {
        tokio::select! {
            r = &mut connect => match r {
                Ok(stream) => stream,
                Err(ChannelError::Refused(e)) => {
                    child.kill().await;
                    return RunEnd::Refused(e);
                }
                Err(e) => {
                    let exit = child.kill().await;
                    return RunEnd::Crashed(format!("no channel handshake ({e}); process {exit}"));
                }
            },
            exit = child.exited() => return RunEnd::Crashed(format!("exited before the handshake: {exit}")),
            cmd = rx.recv() => match cmd {
                None => { child.kill().await; return RunEnd::Gone; }
                Some(Command::Stop(ack)) => {
                    shared.update(|s| s.state = PluginRunState::Stopping);
                    child.kill().await;
                    return RunEnd::Stopped(Some(ack));
                }
                Some(Command::Start(next, ack)) => {
                    shared.update(|s| s.state = PluginRunState::Stopping);
                    child.kill().await;
                    return RunEnd::Replace(next, ack);
                }
            },
        }
    };

    let (in_tx, mut in_rx) = mpsc::channel::<PluginMessage>(256);
    let ch = Channel::start(stream, opts.request_timeout, in_tx);
    *shared.channel.lock() = Some(ch.clone());
    shared.update(|s| s.state = PluginRunState::Running);
    sink.line("daemon", "channel connected");

    // Dropped at the end of this connection, which ends its streams.
    let streams = FrameStreams {
        instance: env.instance.clone(),
        plugin: id.to_owned(),
        granted: spec.granted.clone(),
        slots: opts.frame_slots,
        jobs: env.jobs.clone(),
        cameras: env.cameras.read().clone(),
        channel: ch.clone(),
        open: Arc::default(),
    };
    let event_limiter = EventLimiter::new(opts.plugin_events_per_s);
    let mut last_health = Instant::now();
    let mut beat = tokio::time::interval(opts.heartbeat);
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    beat.tick().await;
    let allowed_silence = opts.heartbeat * opts.missed_heartbeats;
    let end = loop {
        tokio::select! {
            exit = child.exited() => break RunEnd::Crashed(format!("exited: {exit}")),
            () = ch.closed() => {
                // Give the process a moment to exit on its own, then kill it.
                let exit = tokio::select! {
                    e = child.exited() => e,
                    () = tokio::time::sleep(Duration::from_millis(500)) => child.kill().await,
                };
                break RunEnd::Crashed(format!("closed the channel; process {exit}"));
            }
            _ = beat.tick() => {
                if last_health.elapsed() > allowed_silence {
                    let exit = child.kill().await;
                    break RunEnd::Crashed(format!(
                        "missed {} heartbeats; killed ({exit})", opts.missed_heartbeats
                    ));
                }
            }
            msg = in_rx.recv() => match msg {
                Some(PluginMessage::Health(h)) => {
                    last_health = Instant::now();
                    *shared.health.lock() = Some(h);
                }
                Some(PluginMessage::Register(r)) => {
                    last_health = Instant::now();
                    if r.settings && let Some(profiles) = env.profiles.read().clone() {
                        // A plugin that does not read must not stop the supervision.
                        let (ch, manifest) = (ch.clone(), spec.manifest.clone());
                        tokio::spawn(async move {
                            super::settings::push(&ch, &manifest, &profiles).await;
                        });
                    }
                    *shared.registered.lock() = Some(r);
                    // The plugin offers its extensions from here on, not when its state changed.
                    let state = shared.status.borrow().clone();
                    env.events.emit(PluginEvent::State(state));
                }
                Some(PluginMessage::Event(e)) => {
                    if valid_event_name(&e.name) && event_limiter.admit_event() {
                        env.events.emit(PluginEvent::Custom {
                            plugin: id.to_owned(),
                            name: e.name,
                            data: e.data,
                        });
                    }
                }
                Some(PluginMessage::OpenFrameStream(request)) => streams.open(&request),
                Some(PluginMessage::CloseFrameStream(close)) => streams.close(&close.stream),
                Some(PluginMessage::SaveSettings(request)) => {
                    // Stored here so that two saves keep their order; answering may wait.
                    let profiles = env.profiles.read().clone();
                    let reply = super::settings::save(
                        &spec.manifest,
                        profiles.as_deref(),
                        env.profile_events.read().as_ref(),
                        &request,
                    );
                    let registered = shared.registered.lock().as_ref().is_some_and(|r| r.settings);
                    let (ch, manifest) = (ch.clone(), spec.manifest.clone());
                    tokio::spawn(async move {
                        // The new values arrive before the answer.
                        if registered && let Some(profiles) = profiles {
                            super::settings::push(&ch, &manifest, &profiles).await;
                        }
                        let _ = ch.send(DaemonMessage::SettingsSaved(reply)).await;
                    });
                }
                Some(other) => tracing::trace!(plugin = %id, ?other, "plugin message ignored"),
                None => {}
            },
            cmd = rx.recv() => match cmd {
                None => { child.kill().await; break RunEnd::Gone; }
                Some(Command::Stop(ack)) => {
                    graceful_stop(shared, &ch, &mut child, opts.stop_grace).await;
                    break RunEnd::Stopped(Some(ack));
                }
                Some(Command::Start(next, ack)) => {
                    graceful_stop(shared, &ch, &mut child, opts.stop_grace).await;
                    break RunEnd::Replace(next, ack);
                }
            },
        }
    };
    ch.close();
    *shared.registered.lock() = None;
    // "Stopped" means that the camera is free again.
    streams.end().await;
    end
}

async fn graceful_stop(shared: &Shared, ch: &Channel, child: &mut ChildHandle, grace: Duration) {
    shared.update(|s| s.state = PluginRunState::Stopping);
    let grace_ms = u64::try_from(grace.as_millis()).unwrap_or(u64::MAX);
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        ch.send(DaemonMessage::Shutdown(Shutdown { grace_ms })),
    )
    .await;
    if tokio::time::timeout(grace, child.exited()).await.is_err() {
        child.kill().await;
    }
}

/// Plugin event names: `[A-Za-z0-9_.-]{1,64}`.
fn valid_event_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

impl EventLimiter {
    /// Admit a custom plugin event (drops are not reported).
    fn admit_event(&self) -> bool {
        self.admit().is_some()
    }
}
