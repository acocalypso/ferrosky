// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The plugin builder and the connection to the daemon.

use crate::api::{Api, ApiError};
use crate::call::{Failure, Instruction, Request, Response, Trigger};
use crate::frames::{FrameRequest, FrameStream, Streams};
use crate::wire;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ferrosky_proto::plugin::{
    DaemonMessage, EvaluateTrigger, FEATURE_SAVE_SETTINGS, Health, Hello, InstructionResult,
    InstructionStatus, PLUGIN_PROTOCOL, PluginEventMessage, PluginMessage, ProxyRequest, Register,
    RunInstruction, SaveSettings, SettingsSaved, TriggerResult,
};
use futures::future::BoxFuture;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

/// Messages that wait for the connection.
const QUEUE: usize = 256;

/// Longest time running functions get to clean up when the plugin ends.
const CLEAN_UP: Duration = Duration::from_secs(5);
/// Kept free of the grace of the daemon, so that the plugin ends before it is killed.
const BEFORE_KILL: Duration = Duration::from_millis(500);
/// Longest wait for the daemon to store settings.
const SAVE: Duration = Duration::from_secs(10);

/// What Ferrosky tells a plugin in environment variables when it starts it.
#[derive(Clone, Debug)]
pub struct Launch {
    /// `FERROSKY_PLUGIN_ID`: id of the plugin.
    pub id: String,
    /// `FERROSKY_PLUGIN_CHANNEL`: socket or pipe for the messages.
    pub channel: String,
    /// `FERROSKY_PLUGIN_DATA`: folder for the files of the plugin.
    pub data: PathBuf,
    /// `FERROSKY_URL`: address of the API.
    pub url: String,
    /// `FERROSKY_TOKEN`: token for the API.
    pub token: String,
    /// `FERROSKY_CERTIFICATE`: certificate of the API when it uses HTTPS.
    pub certificate: Option<PathBuf>,
}

impl Launch {
    /// Read the variables.
    ///
    /// # Errors
    /// The program was not started by Ferrosky.
    pub fn from_env() -> Result<Self, Error> {
        let var = |name| std::env::var(name).map_err(|_| Error::NotStarted(name));
        Ok(Self {
            id: var("FERROSKY_PLUGIN_ID")?,
            channel: var("FERROSKY_PLUGIN_CHANNEL")?,
            data: var("FERROSKY_PLUGIN_DATA")?.into(),
            url: var("FERROSKY_URL")?,
            token: var("FERROSKY_TOKEN")?,
            certificate: std::env::var_os("FERROSKY_CERTIFICATE").map(PathBuf::from),
        })
    }
}

/// Why the plugin ended.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The program was not started by Ferrosky.
    #[error("{0} is not set: Ferrosky has to start this program")]
    NotStarted(&'static str),
    /// The connection failed.
    #[error("connection to Ferrosky: {0}")]
    Io(#[from] std::io::Error),
    /// Ferrosky refused the plugin.
    #[error("Ferrosky refused the plugin ({reason}): {message}")]
    Refused {
        /// Stable reason id.
        reason: String,
        /// Explanation.
        message: String,
    },
    /// The client for the API could not be made.
    #[error(transparent)]
    Api(#[from] ApiError),
}

type Handler<C, R> = Arc<dyn Fn(C) -> BoxFuture<'static, R> + Send + Sync>;

/// A plugin: what it offers and the functions for it.
pub struct Plugin {
    version: String,
    instructions: BTreeMap<String, Handler<Instruction, Result<Value, Failure>>>,
    triggers: BTreeMap<String, Handler<Trigger, Result<bool, Failure>>>,
    routes: Vec<(String, Handler<Request, Response>)>,
    panels: Vec<String>,
    settings: bool,
    start: Vec<Handler<Host, ()>>,
}

impl fmt::Debug for Plugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plugin")
            .field("version", &self.version)
            .field("offers", &self.register())
            .finish_non_exhaustive()
    }
}

impl Plugin {
    /// A plugin of this version; it must be the version in `plugin.toml`. Use
    /// `env!("CARGO_PKG_VERSION")`.
    #[must_use]
    pub fn new(version: impl Into<String>) -> Self {
        Self {
            version: version.into(),
            instructions: BTreeMap::new(),
            triggers: BTreeMap::new(),
            routes: Vec::new(),
            panels: Vec::new(),
            settings: false,
            start: Vec::new(),
        }
    }

    /// A step for sequences. `kind` is the one in the manifest.
    #[must_use]
    pub fn instruction<F, R>(mut self, kind: &str, run: F) -> Self
    where
        F: Fn(Instruction) -> R + Send + Sync + 'static,
        R: Future<Output = Result<Value, Failure>> + Send + 'static,
    {
        let run: Handler<_, _> = Arc::new(move |call| Box::pin(run(call)));
        self.instructions.insert(kind.to_owned(), run);
        self
    }

    /// A trigger for sequences; the function says whether it fires.
    #[must_use]
    pub fn trigger<F, R>(mut self, kind: &str, fires: F) -> Self
    where
        F: Fn(Trigger) -> R + Send + Sync + 'static,
        R: Future<Output = Result<bool, Failure>> + Send + 'static,
    {
        let fires: Handler<_, _> = Arc::new(move |call| Box::pin(fires(call)));
        self.triggers.insert(kind.to_owned(), fires);
        self
    }

    /// A route below `/plugins/{id}/api`. It answers `path` and everything below it with every
    /// method; the longest matching route wins. The function returns a [`Response`] or a
    /// `Result<Response, Failure>`.
    #[must_use]
    pub fn route<F, R>(mut self, path: &str, answer: F) -> Self
    where
        F: Fn(Request) -> R + Send + Sync + 'static,
        R: Future + Send + 'static,
        R::Output: Into<Response>,
    {
        let answer = Arc::new(answer);
        let answer: Handler<_, _> = Arc::new(move |request| {
            let answer = answer.clone();
            Box::pin(async move { answer(request).await.into() })
        });
        self.routes
            .push((path.trim_end_matches('/').to_owned(), answer));
        self.routes
            .sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));
        self
    }

    /// Show the panel with this id from the manifest.
    #[must_use]
    pub fn panel(mut self, id: &str) -> Self {
        self.panels.push(id.to_owned());
        self
    }

    /// The plugin uses its settings section: [`Host::settings`] has the values.
    #[must_use]
    pub fn settings(mut self) -> Self {
        self.settings = true;
        self
    }

    /// Run this once after the start, beside everything else. With [`Plugin::settings`] it starts
    /// when the settings are there.
    #[must_use]
    pub fn on_start<F, R>(mut self, run: F) -> Self
    where
        F: Fn(Host) -> R + Send + Sync + 'static,
        R: Future<Output = ()> + Send + 'static,
    {
        self.start.push(Arc::new(move |host| Box::pin(run(host))));
        self
    }

    fn register(&self) -> Register {
        let route = |(path, _): &(String, _)| {
            if path.is_empty() {
                "/".to_owned()
            } else {
                path.clone()
            }
        };
        Register {
            instructions: self.instructions.keys().cloned().collect(),
            triggers: self.triggers.keys().cloned().collect(),
            settings: self.settings,
            panels: self.panels.clone(),
            routes: self.routes.iter().map(route).collect(),
        }
    }

    /// Connect to the daemon that started this program and serve it until it says goodbye.
    ///
    /// # Errors
    /// The program was not started by Ferrosky, was refused, or lost the connection.
    pub async fn run(self) -> Result<(), Error> {
        let launch = Launch::from_env()?;
        let stream = wire::connect(&launch.channel).await?;
        self.serve(launch, stream).await
    }

    pub(crate) async fn serve(
        self,
        launch: Launch,
        mut stream: impl wire::Stream,
    ) -> Result<(), Error> {
        let Launch { id, data, .. } = launch;
        let hello = PluginMessage::Hello(Hello {
            protocol: PLUGIN_PROTOCOL,
            manifest_id: id.clone(),
            version: self.version.clone(),
        });
        wire::write(&mut stream, &hello).await?;
        let welcome = match wire::read(&mut stream).await? {
            Some(DaemonMessage::Welcome(welcome)) => welcome,
            Some(DaemonMessage::Refused(refused)) => {
                return Err(Error::Refused {
                    reason: refused.reason,
                    message: refused.message,
                });
            }
            _ => return Err(std::io::Error::from(std::io::ErrorKind::InvalidData).into()),
        };
        let heartbeat = Duration::from_millis(welcome.heartbeat_ms);
        let api = Api::new(&launch.url, launch.token, launch.certificate.as_deref())?;
        let (out, queue) = mpsc::channel(QUEUE);
        let host = Host(Arc::new(Inner {
            id,
            data,
            api,
            out,
            settings: watch::Sender::new(Value::Null),
            health: Mutex::new(Health {
                ok: true,
                message: None,
            }),
            streams: Streams::default(),
            features: welcome.features,
            saves: Mutex::default(),
            stopping: CancellationToken::new(),
            tasks: TaskTracker::new(),
        }));
        let (mut read, write) = tokio::io::split(stream);
        let writer = tokio::spawn(write_all(write, queue));
        host.send(PluginMessage::Register(self.register())).await;
        let beat = tokio::spawn(beat(host.clone(), heartbeat));
        for run in &self.start {
            let run = run(host.clone());
            let (settings, mut changes) = (self.settings, host.settings_changes());
            host.spawn(async move {
                if settings && changes.wait_for(|values| !values.is_null()).await.is_err() {
                    return;
                }
                run.await;
            });
        }

        let mut running: HashMap<u64, CancellationToken> = HashMap::new();
        let mut grace = CLEAN_UP;
        let result = loop {
            match wire::read(&mut read).await {
                Ok(Some(DaemonMessage::Shutdown(end))) => {
                    let daemon = Duration::from_millis(end.grace_ms);
                    grace = grace.min(daemon.saturating_sub(BEFORE_KILL));
                    break Ok(());
                }
                Ok(Some(message)) => self.handle(&host, message, &mut running),
                Ok(None) => break Ok(()),
                Err(error) => break Err(error.into()),
            }
        };
        // Whoever waits for `stopping` gets a moment to clean up.
        host.0.stopping.cancel();
        host.0.streams.end();
        lock(&host.0.saves).waiting.clear();
        for (_, cancel) in running {
            cancel.cancel();
        }
        beat.abort();
        host.0.tasks.close();
        let _ = tokio::time::timeout(grace, host.0.tasks.wait()).await;
        writer.abort();
        result
    }

    fn handle(
        &self,
        host: &Host,
        message: DaemonMessage,
        running: &mut HashMap<u64, CancellationToken>,
    ) {
        match message {
            DaemonMessage::Request(request) => self.answer(host, request),
            DaemonMessage::RunInstruction(call) => {
                running.retain(|_, cancel| !cancel.is_cancelled());
                let cancel = CancellationToken::new();
                running.insert(call.id, cancel.clone());
                self.execute(host, call, cancel);
            }
            DaemonMessage::CancelInstruction(cancel) => {
                if let Some(cancel) = running.remove(&cancel.id) {
                    cancel.cancel();
                }
            }
            DaemonMessage::EvaluateTrigger(call) => self.evaluate(host, call),
            DaemonMessage::SettingsChanged(changed) => {
                host.0.settings.send_replace(changed.values);
            }
            DaemonMessage::FrameStreamOffer(offer) => host.0.streams.offered(offer),
            DaemonMessage::FrameStreamRefused(refused) => host.0.streams.refused(refused),
            DaemonMessage::FrameAvailable(new) => host.0.streams.available(&new),
            DaemonMessage::FrameStreamEnded(ended) => host.0.streams.ended(ended),
            DaemonMessage::SettingsSaved(saved) => {
                if let Some(waiting) = lock(&host.0.saves).waiting.remove(&saved.id) {
                    let _ = waiting.send(saved);
                }
            }
            _ => {}
        }
    }

    fn answer(&self, host: &Host, request: ProxyRequest) {
        let found = self.routes.iter().find(|(path, _)| {
            request
                .path
                .strip_prefix(path.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        });
        let id = request.id;
        let Some((_, handler)) = found else {
            let answer = Response::problem(404, "the plugin has no such route");
            let sender = host.clone();
            host.spawn(async move { sender.send(answer.message(id)).await });
            return;
        };
        let body = request
            .body
            .and_then(|body| STANDARD.decode(body).ok())
            .unwrap_or_default();
        let answer = handler(Request {
            host: host.clone(),
            method: request.method,
            path: request.path,
            query: request.query,
            headers: request.headers,
            body,
        });
        let sender = host.clone();
        host.spawn(async move {
            // A panic must not leave the caller waiting.
            let answer = tokio::spawn(answer).await;
            let answer =
                answer.unwrap_or_else(|_| Response::problem(500, "the plugin has a bug here"));
            sender.send(answer.message(id)).await;
        });
    }

    fn execute(&self, host: &Host, call: RunInstruction, cancel: CancellationToken) {
        let id = call.id;
        let handled = CancellationToken::new();
        let run = self.instructions.get(&call.kind).map(|handler| {
            handler(Instruction {
                host: host.clone(),
                settings: call.settings,
                context: call.context,
                id,
                cancelled: cancel.clone(),
                handled: handled.clone(),
            })
        });
        let sender = host.clone();
        host.spawn(async move {
            let result = match run {
                None => Err(Failure::new("the plugin has no such step")),
                Some(run) => {
                    let mut run = tokio::spawn(run);
                    // A function that did not take the token is dropped when the step should end.
                    let result = tokio::select! {
                        biased;
                        result = &mut run => Some(result),
                        () = cancel.cancelled(), if !handled.is_cancelled() => None,
                    };
                    match result {
                        Some(result) => finished(result),
                        None if handled.is_cancelled() => finished(run.await),
                        None => {
                            run.abort();
                            Err(Failure::new("cancelled"))
                        }
                    }
                }
            };
            let (status, message, data) = match result {
                _ if cancel.is_cancelled() => (InstructionStatus::Cancelled, None, Value::Null),
                Ok(data) => (InstructionStatus::Succeeded, None, data),
                Err(failure) => (
                    InstructionStatus::Failed,
                    Some(failure.to_string()),
                    Value::Null,
                ),
            };
            sender
                .send(PluginMessage::InstructionResult(InstructionResult {
                    id,
                    status,
                    message,
                    data,
                }))
                .await;
            // Marks the entry of the step as done.
            cancel.cancel();
        });
    }

    fn evaluate(&self, host: &Host, call: EvaluateTrigger) {
        let id = call.id;
        let fires = self.triggers.get(&call.kind).map(|handler| {
            handler(Trigger {
                host: host.clone(),
                settings: call.settings,
                context: call.context,
            })
        });
        let sender = host.clone();
        host.spawn(async move {
            let result = match fires {
                None => Err(Failure::new("the plugin has no such trigger")),
                Some(fires) => finished(tokio::spawn(fires).await),
            };
            sender
                .send(PluginMessage::TriggerResult(TriggerResult {
                    id,
                    fire: matches!(result, Ok(true)),
                    message: result.err().map(|failure| failure.to_string()),
                }))
                .await;
        });
    }
}

/// The result of a function of the plugin; a panic is a failure.
fn finished<T>(result: Result<Result<T, Failure>, tokio::task::JoinError>) -> Result<T, Failure> {
    result.unwrap_or_else(|_| Err(Failure::new("the plugin has a bug here")))
}

async fn write_all(
    mut stream: impl tokio::io::AsyncWrite + Unpin,
    mut queue: mpsc::Receiver<PluginMessage>,
) {
    while let Some(message) = queue.recv().await {
        if let Err(error) = wire::write(&mut stream, &message).await {
            eprintln!("cannot send to Ferrosky: {error}");
            // A message that is too large is lost; the connection still works.
            if error.kind() != std::io::ErrorKind::InvalidData {
                return;
            }
        }
    }
}

async fn beat(host: Host, every: Duration) {
    // Three missed signs of life restart the plugin.
    let mut tick = tokio::time::interval((every / 2).max(Duration::from_millis(10)));
    loop {
        tick.tick().await;
        let health = lock(&host.0.health).clone();
        host.send(PluginMessage::Health(health)).await;
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Saves without an answer.
#[derive(Default)]
struct Saves {
    last_id: u64,
    waiting: HashMap<u64, oneshot::Sender<SettingsSaved>>,
}

struct Inner {
    id: String,
    data: PathBuf,
    api: Api,
    out: mpsc::Sender<PluginMessage>,
    settings: watch::Sender<Value>,
    health: Mutex<Health>,
    streams: Streams,
    /// What the daemon understands beyond the first protocol.
    features: Vec<String>,
    saves: Mutex<Saves>,
    stopping: CancellationToken,
    tasks: TaskTracker,
}

/// The daemon as the plugin sees it. Cloning is cheap.
#[derive(Clone)]
pub struct Host(Arc<Inner>);

impl fmt::Debug for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Host")
            .field("id", &self.0.id)
            .finish_non_exhaustive()
    }
}

impl Host {
    /// Id of the plugin.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.0.id
    }

    /// The folder for the files of the plugin. It survives updates.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.0.data
    }

    /// The Ferrosky API with the rights the user granted.
    #[must_use]
    pub fn api(&self) -> &Api {
        &self.0.api
    }

    /// Publish `plugin.<id>.<name>` for panels and other clients. Names have up to 64 letters,
    /// digits, `_`, `.` and `-`. An event is dropped when too many wait.
    pub fn event(&self, name: &str, data: &impl Serialize) {
        if let Ok(data) = serde_json::to_value(data) {
            self.send_now(PluginMessage::Event(PluginEventMessage {
                name: name.to_owned(),
                data,
            }));
        }
    }

    /// Say whether the plugin works, with a short text for the user.
    pub fn health(&self, ok: bool, text: Option<&str>) {
        let health = Health {
            ok,
            message: text.map(str::to_owned),
        };
        lock(&self.0.health).clone_from(&health);
        self.send_now(PluginMessage::Health(health));
    }

    /// The values of the settings section, secrets included: never log them. `null` before the
    /// first message and without [`Plugin::settings`].
    #[must_use]
    pub fn settings(&self) -> Value {
        self.0.settings.borrow().clone()
    }

    /// Follow the settings.
    #[must_use]
    pub fn settings_changes(&self) -> watch::Receiver<Value> {
        self.0.settings.subscribe()
    }

    /// Change the plugin's own settings section of the active profile, as the user would:
    /// `values` is merged into what is stored (RFC 7396). A member left out stays, secrets
    /// included, `null` removes one, and a list is replaced as a whole. The result must fit the
    /// schema of the manifest. [`Host::settings`] has the new values when this returns. No
    /// permission is needed, and no other settings can be reached.
    ///
    /// Save when something changes, not when the plugin ends: the daemon takes nothing then.
    ///
    /// # Errors
    /// Reasons: `invalid-request` (the values do not fit the schema), `not-supported` (no settings
    /// section, or Ferrosky before 0.2.18), `shutting-down` and `settings-not-saved`.
    pub async fn save_settings(&self, values: &impl Serialize) -> Result<(), Failure> {
        if !self.0.features.iter().any(|f| f == FEATURE_SAVE_SETTINGS) {
            return Err(Failure::with_reason(
                "not-supported",
                "this Ferrosky cannot save settings for a plugin; it needs 0.2.18 or newer",
            ));
        }
        let values = serde_json::to_value(values)?;
        let (answer, answered) = oneshot::channel();
        let id = {
            let mut saves = lock(&self.0.saves);
            if self.0.stopping.is_cancelled() {
                return Err(Failure::with_reason(
                    "shutting-down",
                    "the plugin is ending",
                ));
            }
            saves.last_id += 1;
            let id = saves.last_id;
            saves.waiting.insert(id, answer);
            id
        };
        self.send(PluginMessage::SaveSettings(SaveSettings { id, values }))
            .await;
        let saved = tokio::time::timeout(SAVE, answered).await;
        lock(&self.0.saves).waiting.remove(&id);
        let saved = saved
            .map_err(|_| Failure::with_reason("settings-not-saved", "Ferrosky did not answer"))?
            .map_err(|_| Failure::with_reason("shutting-down", "the plugin is ending"))?;
        match saved.reason {
            None => Ok(()),
            Some(reason) => Err(Failure::with_reason(
                reason,
                saved.message.unwrap_or_default(),
            )),
        }
    }

    /// Cancelled when the plugin should end.
    #[must_use]
    pub fn stopping(&self) -> &CancellationToken {
        &self.0.stopping
    }

    /// Run a camera and read its frames. Needs `frameStream = true` and the camera among the
    /// devices in the permissions. Nothing else can use the camera until the stream is dropped.
    ///
    /// # Errors
    /// Ferrosky refused: no permission, no camera, the camera is in use, or an impossible request.
    pub async fn open_frames(&self, request: FrameRequest) -> Result<FrameStream, Failure> {
        self.0.streams.open(self, request).await
    }

    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        self.0.tasks.spawn(task);
    }

    pub(crate) async fn send(&self, message: PluginMessage) {
        let _ = self.0.out.send(message).await;
    }

    /// Send without waiting; the message is lost when the queue is full.
    pub(crate) fn send_now(&self, message: PluginMessage) {
        let _ = self.0.out.try_send(message);
    }

    pub(crate) fn streams(&self) -> &Streams {
        &self.0.streams
    }
}
