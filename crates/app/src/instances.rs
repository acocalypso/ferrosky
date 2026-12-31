// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Further instances on the same computer.
//!
//! The daemon a user starts is the main instance. It starts the others as child processes, keeps
//! them running and stops them with itself, so no service has to be set up for them. A child talks
//! to the main instance over its standard input and output ([`link`]) and passes every question
//! about the instances on, which is why a client gets the same answers from all of them.
//!
//! [`group`] holds the group a user has set up through the API.

mod devices;
pub mod group;
mod link;
mod main;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::instances::{
    CreateInstanceRequest, GroupRequest, InstanceAccessDto, InstanceDevicesDto, InstancesDto,
    LocalInstanceDto, LocalInstanceState,
};
use ferrosky_proto::{PairedClientDto, ProblemCode};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::{CoreHandle, WeakCore};
use devices::Rig;
use link::{Line, Question, Shared, Side, Status};
use main::Main;
pub use main::{Launcher, Ports};

/// Exit code of a child that wants to be started again.
pub const EXIT_RESTART: u8 = 76;
/// How often a child looks whether its state has changed.
const LOOK: Duration = Duration::from_secs(1);

/// The place of a daemon among the instances of its computer.
#[derive(Default)]
pub enum Place {
    /// It knows no others and cannot start any.
    #[default]
    Alone,
    /// It starts the others.
    Main(Box<Launcher>),
    /// Another daemon started it.
    Child,
}

/// Why a request about the instances or the group was refused.
#[derive(Clone, Debug, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct Refusal {
    /// Kind of the problem.
    pub code: ProblemCode,
    /// Stable reason.
    pub reason: String,
    /// The reason in English.
    pub message: String,
    /// Values of the reason.
    #[serde(default)]
    pub args: Vec<(String, String)>,
}

impl Refusal {
    fn new(code: ProblemCode, reason: &str, message: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.to_owned(),
            message: message.into(),
            args: Vec::new(),
        }
    }

    fn with(mut self, name: &str, value: impl Into<String>) -> Self {
        self.args.push((name.to_owned(), value.into()));
        self
    }

    fn unreachable() -> Self {
        Self::new(
            ProblemCode::Unavailable,
            "instance-unreachable",
            "the instance does not answer",
        )
    }

    fn unsupported() -> Self {
        Self::new(
            ProblemCode::InvalidState,
            "instances-unsupported",
            "this daemon cannot manage further instances",
        )
    }

    fn unknown(name: &str) -> Self {
        Self::new(
            ProblemCode::NotFound,
            "instance-unknown",
            format!("there is no instance {name}"),
        )
        .with("instance", name)
    }

    fn not_running(name: &str) -> Self {
        Self::new(
            ProblemCode::InvalidState,
            "instance-not-running",
            format!("the instance {name} is not running"),
        )
        .with("instance", name)
    }

    fn busy(name: &str) -> Self {
        Self::new(
            ProblemCode::ResourceBusy,
            "instance-busy",
            format!("the instance {name} is working"),
        )
        .with("instance", name)
    }

    fn internal(error: impl std::fmt::Display) -> Self {
        tracing::error!(%error, "a request about the instances failed");
        Self::new(ProblemCode::Internal, "internal", "internal error")
    }
}

/// A request only the main instance can carry out.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "do")]
enum Command {
    List,
    Create(CreateInstanceRequest),
    Start {
        name: String,
    },
    Stop {
        name: String,
        force: bool,
    },
    Remove {
        name: String,
        force: bool,
    },
    Access {
        name: String,
        client: String,
    },
    Devices,
    Assign {
        name: String,
        kind: DeviceKind,
        device: Option<String>,
    },
    Form {
        request: GroupRequest,
        force: bool,
    },
    Dissolve {
        force: bool,
    },
    Password {
        hash: String,
    },
}

enum Role {
    Alone,
    Main(Arc<Main>),
    Child(OnceLock<Line>),
}

/// The instances of this computer as one daemon sees them.
pub struct Instances {
    role: Role,
}

impl Instances {
    pub(crate) fn new(place: Place, data: &std::path::Path) -> Self {
        Self {
            role: match place {
                Place::Alone => Role::Alone,
                Place::Main(launcher) => Role::Main(Main::open(*launcher, data)),
                Place::Child => Role::Child(OnceLock::new()),
            },
        }
    }

    /// Start the instances that ran last time. A child opens its line to the main instance.
    pub(crate) fn start(&self, core: &CoreHandle) {
        match &self.role {
            Role::Alone => {}
            Role::Main(main) => main.start(core.downgrade()),
            Role::Child(line) => {
                let side = Arc::new(ChildSide(core.downgrade()));
                let (open, closed) = Line::open(tokio::io::stdin(), tokio::io::stdout(), side);
                let _ = line.set(open);
                let core = core.clone();
                tokio::spawn(async move {
                    let _ = closed.await;
                    tracing::info!("the main instance has closed the line");
                    core.request_shutdown();
                });
            }
        }
    }

    /// Called once the API of this daemon answers: a child reports its state from now on.
    pub fn ready(&self, core: &CoreHandle) {
        let Role::Child(line) = &self.role else {
            return;
        };
        let Some(line) = line.get().cloned() else {
            return;
        };
        let (stop, weak) = (core.shutdown_token(), core.downgrade());
        tokio::spawn(async move {
            let mut told = None;
            loop {
                let Some(core) = weak.upgrade() else { return };
                let status = Status {
                    port: core.instance().port,
                    busy: core.own_work().is_some(),
                    role: core.role(),
                    group: core
                        .config()
                        .peers
                        .as_ref()
                        .map(|peers| peers.group.clone()),
                };
                drop(core);
                if told.as_ref() != Some(&status) {
                    line.tell_status(status.clone());
                    told = Some(status);
                }
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(LOOK) => {}
                }
            }
        });
    }

    /// Another daemon started this one.
    #[must_use]
    pub fn is_child(&self) -> bool {
        matches!(self.role, Role::Child(_))
    }

    /// An instance this one has started is working.
    #[must_use]
    pub fn others_busy(&self) -> bool {
        matches!(&self.role, Role::Main(main) if main.busy(None).is_some())
    }

    async fn run<T: DeserializeOwned>(
        &self,
        core: &CoreHandle,
        command: Command,
    ) -> Result<T, Refusal> {
        let value = match &self.role {
            Role::Alone => return Err(Refusal::unsupported()),
            Role::Main(main) => {
                main.clone()
                    .run(core.instance().name.clone(), command)
                    .await?
            }
            Role::Child(line) => {
                let line = line.get().ok_or_else(Refusal::unreachable)?;
                line.ask(Question::Main { command }).await?
            }
        };
        serde_json::from_value(value).map_err(Refusal::internal)
    }

    /// The instances on this computer.
    ///
    /// # Errors
    /// The main instance does not answer.
    pub async fn list(&self, core: &CoreHandle) -> Result<InstancesDto, Refusal> {
        if matches!(self.role, Role::Alone) {
            return Ok(InstancesDto {
                supported: false,
                instances: vec![LocalInstanceDto {
                    current: true,
                    ..own(core)
                }],
            });
        }
        let mut list: InstancesDto = self.run(core, Command::List).await?;
        for instance in &mut list.instances {
            instance.current = instance.name == core.instance().name;
        }
        Ok(list)
    }

    /// Create an instance with the basic settings of the main one, and start it.
    ///
    /// # Errors
    /// The name is invalid or taken.
    pub async fn create(
        &self,
        core: &CoreHandle,
        request: CreateInstanceRequest,
    ) -> Result<(), Refusal> {
        self.run(core, Command::Create(request)).await
    }

    /// Start an instance, now and with every start of the main one.
    ///
    /// # Errors
    /// The main instance does not manage it.
    pub async fn launch(&self, core: &CoreHandle, name: String) -> Result<(), Refusal> {
        self.run(core, Command::Start { name }).await
    }

    /// Stop an instance until it is started again.
    ///
    /// # Errors
    /// The main instance does not manage it, or it is working and `force` is not set.
    pub async fn stop(&self, core: &CoreHandle, name: String, force: bool) -> Result<(), Refusal> {
        self.run(core, Command::Stop { name, force }).await
    }

    /// Stop an instance and take it off the list. Its files stay.
    ///
    /// # Errors
    /// As for [`Instances::stop`], or it belongs to a group.
    pub async fn remove(
        &self,
        core: &CoreHandle,
        name: String,
        force: bool,
    ) -> Result<(), Refusal> {
        self.run(core, Command::Remove { name, force }).await
    }

    /// The way into an instance for a device.
    ///
    /// # Errors
    /// The instance does not run or the name of the device is invalid.
    pub async fn access(
        &self,
        core: &CoreHandle,
        name: String,
        client: String,
    ) -> Result<InstanceAccessDto, Refusal> {
        self.run(core, Command::Access { name, client }).await
    }

    /// Which device belongs to which instance on this computer.
    ///
    /// # Errors
    /// The main instance does not answer.
    pub async fn devices(&self, core: &CoreHandle) -> Result<InstanceDevicesDto, Refusal> {
        if matches!(self.role, Role::Alone) {
            let own = (core.instance().name.clone(), true, Some(Rig::of(core)));
            return Ok(InstanceDevicesDto {
                instances: devices::overview(core, vec![own]),
            });
        }
        self.run(core, Command::Devices).await
    }

    /// Choose the device of a slot in the active profile of an instance on this computer.
    ///
    /// # Errors
    /// The instance is unknown or not managed here, or has a device connected in the slot.
    pub async fn assign(
        &self,
        core: &CoreHandle,
        name: String,
        kind: DeviceKind,
        device: Option<String>,
    ) -> Result<(), Refusal> {
        if name == core.instance().name {
            return devices::assign(core, kind, device.as_deref());
        }
        if matches!(self.role, Role::Alone) {
            return Err(Refusal::unknown(&name));
        }
        self.run(core, Command::Assign { name, kind, device }).await
    }

    /// Form or change a group of instances on this computer. They restart shortly after.
    ///
    /// # Errors
    /// An instance is unknown or working, or the values are invalid.
    pub async fn form_group(
        &self,
        core: &CoreHandle,
        request: GroupRequest,
        force: bool,
    ) -> Result<(), Refusal> {
        self.run(core, Command::Form { request, force }).await
    }

    /// Dissolve the group of this instance. Its members on this computer restart shortly after.
    ///
    /// # Errors
    /// An instance is working.
    pub async fn dissolve_group(&self, core: &CoreHandle, force: bool) -> Result<(), Refusal> {
        if matches!(self.role, Role::Alone) {
            return group::leave(core, force).await;
        }
        self.run(core, Command::Dissolve { force }).await
    }

    /// Give the new access password to the other instances: one password opens all of them.
    pub async fn share_password(&self, core: &CoreHandle) {
        let Some(hash) = core.tokens().password_hash() else {
            return;
        };
        if matches!(self.role, Role::Alone) {
            return;
        }
        if let Err(error) = self.run::<Value>(core, Command::Password { hash }).await {
            tracing::warn!(%error, "the other instances keep their password");
        }
    }

    /// The main instance passes its choice about the web interface on.
    pub fn share_web(&self) {
        if let Role::Main(main) = &self.role {
            main.share();
        }
    }

    /// Ask every child to end. [`Instances::ended`] waits for them.
    pub(crate) fn close(&self) {
        if let Role::Main(main) = &self.role {
            main.close();
        }
    }

    pub(crate) async fn ended(&self) {
        if let Role::Main(main) = &self.role {
            main.ended().await;
        }
    }
}

/// This daemon as an entry of the list.
fn own(core: &CoreHandle) -> LocalInstanceDto {
    LocalInstanceDto {
        name: core.instance().name.clone(),
        port: core.instance().port,
        state: LocalInstanceState::Running,
        main: true,
        busy: core.own_work().is_some(),
        role: core.role(),
        group: core
            .config()
            .peers
            .as_ref()
            .map(|peers| peers.group.clone()),
        ..LocalInstanceDto::default()
    }
}

async fn admit(core: &CoreHandle, client: String) -> Result<PairedClientDto, Refusal> {
    core.tokens()
        .admit(&client, core.device_token_expiry())
        .await
        .map_err(|error| match error {
            crate::tokens::AccessError::InvalidClientName => Refusal::new(
                ProblemCode::ValidationFailed,
                "client-name-invalid",
                error.to_string(),
            ),
            error => Refusal::internal(error),
        })
}

/// What a child does with the messages of the main instance.
struct ChildSide(WeakCore);

impl Side for ChildSide {
    fn answer(self: Arc<Self>, question: Question) -> BoxFuture<'static, Result<Value, Refusal>> {
        Box::pin(async move {
            let core = self.0.upgrade().ok_or_else(Refusal::unreachable)?;
            match question {
                Question::Access { client } => {
                    let client = admit(&core, client).await?;
                    serde_json::to_value(client).map_err(Refusal::internal)
                }
                Question::Devices => {
                    serde_json::to_value(Rig::of(&core)).map_err(Refusal::internal)
                }
                Question::Assign { kind, device } => {
                    devices::assign(&core, kind, device.as_deref()).map(|()| Value::Null)
                }
                Question::Main { .. } => Err(Refusal::unsupported()),
            }
        })
    }

    fn shared(&self, shared: Shared) {
        let Some(core) = self.0.upgrade() else { return };
        tokio::spawn(async move {
            let tokens = core.tokens().clone();
            let adopted =
                tokio::task::spawn_blocking(move || tokens.adopt_password(shared.password)).await;
            if !matches!(adopted, Ok(Ok(()))) {
                tracing::warn!("could not take over the access password");
            }
            if core.web().settings() != shared.web
                && let Err(error) = core.web().set(shared.web).await
            {
                tracing::warn!(%error, "could not take over the choice about the web interface");
            }
        });
    }
}

/// Text that may be read by several tasks.
type Text = Arc<Mutex<Option<String>>>;
