// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Runtime INDI provider and transitions between configured server endpoints.

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};

use ferrosky_core::{
    CancellationToken,
    error::{DeviceError, DeviceResult, ErrorKind},
    kind::DeviceKind,
};
use ferrosky_equipment::{ActorCtx, AnyHandle, DeviceDescriptor, DeviceManager, DeviceProvider};
use ferrosky_indi::provider::{IndiConfig, IndiManagedConfig, IndiProvider};
use ferrosky_profile::settings::{IndiMode, IndiServerSettings};
use ferrosky_proto::{IndiServerConfigDto, IndiServerDto, IndiServerMode, IndiSetupDto};
use futures::future::BoxFuture;
use tokio::sync::RwLock;

use super::catalogue;

/// A lifecycle command for the daemon's INDI control session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndiServerAction {
    /// Start the saved endpoint, opening a control connection.
    Start,
    /// Disconnect INDI equipment and stop the control session.
    Stop,
    /// Disconnect INDI equipment and open a fresh session using the saved settings.
    Restart,
}

struct ActiveServer {
    view: IndiServerConfigDto,
    provider: IndiProvider,
}

pub(crate) struct IndiServer {
    bootstrap: Option<IndiConfig>,
    runtime: PathBuf,
    active: RwLock<Option<ActiveServer>>,
}

impl IndiServer {
    pub(crate) fn new(bootstrap: Option<&IndiConfig>, runtime: &Path) -> DeviceResult<Self> {
        let active = bootstrap
            .map(|config| init(bootstrap_view(config), config, runtime))
            .transpose()?;
        Ok(Self {
            bootstrap: bootstrap.cloned(),
            runtime: runtime.to_owned(),
            active: RwLock::new(active),
        })
    }

    fn configured(&self, saved: Option<&IndiServerSettings>) -> Option<IndiServerConfigDto> {
        saved
            .map(view)
            .or_else(|| self.bootstrap.as_ref().map(bootstrap_view))
    }

    pub(crate) async fn status(&self, saved: Option<&IndiServerSettings>) -> IndiServerDto {
        let active = self.active.read().await;
        let running = if let Some(active) = active.as_ref() {
            active.provider.is_running().await
        } else {
            false
        };
        IndiServerDto {
            configured: self.configured(saved),
            active: active
                .as_ref()
                .filter(|_| running)
                .map(|active| active.view.clone()),
            running,
            managed_supported: cfg!(target_os = "linux"),
            setup: IndiSetupDto::default(),
        }
    }

    /// Drivers of the running private server that found no device, by their catalogue id.
    pub(crate) async fn silent_drivers(&self) -> Vec<String> {
        let active = self.active.read().await;
        let Some(active) = active.as_ref() else {
            return Vec::new();
        };
        active
            .provider
            .silent_drivers()
            .await
            .unwrap_or_default()
            .iter()
            .filter_map(|driver| Path::new(driver).file_name()?.to_str().map(str::to_owned))
            .collect()
    }

    /// The program that starts the private server: the configured one or the installed one.
    pub(crate) fn program(&self) -> Option<PathBuf> {
        let configured = self
            .bootstrap
            .as_ref()
            .and_then(|config| config.managed.as_ref())
            .map(|managed| managed.executable.as_path())
            .filter(|program| program.is_absolute());
        match configured {
            Some(program) => program.is_file().then(|| program.to_owned()),
            None => catalogue::server(),
        }
    }

    pub(crate) async fn properties(
        &self,
        device: Option<&str>,
    ) -> DeviceResult<ferrosky_indi::property::PropertyStore> {
        if let Some(active) = self.active.read().await.as_ref() {
            active.provider.cached_properties(device).await
        } else {
            Ok(ferrosky_indi::property::PropertyStore::new())
        }
    }

    pub(crate) async fn shutdown(&self) {
        if let Some(active) = self.active.write().await.take() {
            active.provider.stop().await;
        }
    }

    pub(crate) async fn transition(
        &self,
        action: IndiServerAction,
        saved: Option<&IndiServerSettings>,
        equipment: &DeviceManager,
        token: &CancellationToken,
    ) -> DeviceResult<()> {
        let mut active = self.active.write().await;
        if token.is_cancelled() {
            return Err(DeviceError::cancelled());
        }
        let desired = if action == IndiServerAction::Stop {
            None
        } else {
            let view = self.configured(saved).ok_or_else(|| {
                DeviceError::invalid("configure an INDI server first")
                    .with_reason("indi-server-not-configured")
            })?;
            if action == IndiServerAction::Start
                && let Some(existing) = active.as_ref()
            {
                if existing.view == view {
                    return existing.provider.start().await;
                }
                if existing.provider.is_running().await {
                    return Err(DeviceError::new(
                        ErrorKind::Conflict,
                        "restart INDI to apply the saved server settings",
                    )
                    .with_reason("indi-restart-to-apply"));
                }
            }
            let config = self.provider_config(saved).await?;
            Some(init(view, &config, &self.runtime)?)
        };
        if token.is_cancelled() {
            return Err(DeviceError::cancelled());
        }
        if active.is_some() {
            retire(equipment, &mut active).await?;
        }
        if let Some(candidate) = desired {
            if candidate.view.mode == IndiServerMode::Managed && answers(candidate.view.port).await
            {
                return Err(DeviceError::new(
                    ErrorKind::Conflict,
                    "another program already uses the INDI port",
                )
                .with_reason("indi-port-in-use")
                .with_arg("port", candidate.view.port.to_string()));
            }
            candidate.provider.start().await?;
            if token.is_cancelled() {
                candidate.provider.stop().await;
                return Err(DeviceError::cancelled());
            }
            *active = Some(candidate);
        }
        Ok(())
    }

    async fn provider_config(
        &self,
        saved: Option<&IndiServerSettings>,
    ) -> DeviceResult<IndiConfig> {
        let initial = self.bootstrap.clone().unwrap_or_default();
        let Some(settings) = saved else {
            return Ok(initial);
        };
        let (server, managed) = match settings.mode {
            IndiMode::Remote => (resolve_remote(settings, initial.timeout_ms).await?, None),
            IndiMode::Managed => {
                if !cfg!(target_os = "linux") {
                    return Err(
                        DeviceError::not_supported("managed INDI server on this platform")
                            .with_reason("indi-managed-unsupported"),
                    );
                }
                let program = self.program().ok_or_else(|| {
                    DeviceError::not_supported("a private INDI server without indiserver")
                        .with_reason("indi-server-missing")
                })?;
                let installed = catalogue::drivers().await?;
                let drivers = settings
                    .drivers
                    .iter()
                    .map(|id| {
                        installed
                            .iter()
                            .find(|driver| driver.dto.id == *id)
                            .and_then(|driver| driver.executable.as_ref())
                            .and_then(|path| path.to_str())
                            .map(str::to_owned)
                            .ok_or_else(|| {
                                DeviceError::invalid(format!(
                                    "INDI driver {id} is not installed in the local catalogue"
                                ))
                                .with_reason("indi-driver-not-installed")
                                .with_arg("driver", id)
                            })
                    })
                    .collect::<DeviceResult<Vec<_>>>()?;
                let managed = IndiManagedConfig {
                    executable: program,
                    drivers,
                };
                (
                    SocketAddr::from((Ipv4Addr::LOCALHOST, settings.port)),
                    Some(managed),
                )
            }
        };
        Ok(IndiConfig {
            server,
            managed,
            ports: settings.ports.clone(),
            ..initial
        })
    }
}

impl DeviceProvider for IndiServer {
    fn backend(&self) -> &'static str {
        "indi"
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if let Some(active) = self.active.read().await.as_ref() {
                active.provider.discover(kind).await
            } else {
                Ok(Vec::new())
            }
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        descriptor
            .id
            .starts_with("indi:")
            .then(|| ferrosky_indi::provider::claim_key(descriptor))
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let active = self.active.read().await;
            let active = active.as_ref().ok_or_else(|| {
                DeviceError::new(ErrorKind::Disconnected, "start the INDI server first")
                    .with_reason("indi-server-not-started")
            })?;
            active.provider.open(ctx).await
        })
    }
}

/// Whether a program on this computer accepts connections at `port`.
pub(crate) async fn answers(port: u16) -> bool {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    tokio::time::timeout(
        Duration::from_millis(300),
        tokio::net::TcpStream::connect(address),
    )
    .await
    .is_ok_and(|connection| connection.is_ok())
}

async fn retire(equipment: &DeviceManager, active: &mut Option<ActiveServer>) -> DeviceResult<()> {
    let mut failure = None;
    for kind in DeviceKind::ALL.into_iter().rev() {
        if equipment
            .handle(kind)
            .is_some_and(|handle| handle.descriptor().backend == "indi")
            && let Err(error) = equipment.disconnect(kind).await
        {
            failure.get_or_insert(error);
        }
    }
    let stopped = if let Some(active) = active.take() {
        active.provider.stop_checked().await
    } else {
        Ok(())
    };
    equipment.invalidate_backend("indi").await;
    stopped?;
    failure.map_or(Ok(()), Err)
}

async fn resolve_remote(
    settings: &IndiServerSettings,
    timeout_ms: u64,
) -> DeviceResult<SocketAddr> {
    let addresses = tokio::time::timeout(
        Duration::from_millis(timeout_ms),
        tokio::net::lookup_host((settings.host.as_str(), settings.port)),
    )
    .await
    .map_err(|_| {
        DeviceError::new(ErrorKind::Timeout, "INDI hostname resolution timed out")
            .with_reason("indi-host-timeout")
    })?
    .map_err(|error| {
        DeviceError::new(
            ErrorKind::Disconnected,
            "could not resolve the INDI hostname",
        )
        .with_reason("indi-host-unresolved")
        .with_arg("host", &settings.host)
        .with_source(error)
    })?;
    addresses
        .into_iter()
        .filter(|address| !address.ip().is_unspecified())
        .min_by_key(SocketAddr::is_ipv6)
        .ok_or_else(|| {
            DeviceError::invalid("the INDI hostname resolved to no usable address")
                .with_reason("indi-host-no-address")
                .with_arg("host", &settings.host)
        })
}

fn init(
    view: IndiServerConfigDto,
    config: &IndiConfig,
    runtime: &Path,
) -> DeviceResult<ActiveServer> {
    let provider = IndiProvider::new_in(config, runtime)?;
    Ok(ActiveServer { view, provider })
}

pub(crate) fn settings(value: IndiServerConfigDto) -> IndiServerSettings {
    IndiServerSettings {
        mode: match value.mode {
            IndiServerMode::Remote => IndiMode::Remote,
            IndiServerMode::Managed => IndiMode::Managed,
        },
        host: value.host,
        port: value.port,
        drivers: value.drivers,
        ports: value.ports,
    }
}

fn view(saved: &IndiServerSettings) -> IndiServerConfigDto {
    IndiServerConfigDto {
        mode: match saved.mode {
            IndiMode::Remote => IndiServerMode::Remote,
            IndiMode::Managed => IndiServerMode::Managed,
        },
        host: saved.host.clone(),
        port: saved.port,
        drivers: saved.drivers.clone(),
        ports: saved.ports.clone(),
    }
}

fn bootstrap_view(config: &IndiConfig) -> IndiServerConfigDto {
    IndiServerConfigDto {
        mode: if config.managed.is_some() {
            IndiServerMode::Managed
        } else {
            IndiServerMode::Remote
        },
        host: config.server.ip().to_string(),
        port: config.server.port(),
        ports: config.ports.clone(),
        drivers: config
            .managed
            .as_ref()
            .into_iter()
            .flat_map(|managed| {
                managed.drivers.iter().filter_map(|item| {
                    Path::new(item)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map(str::to_owned)
                })
            })
            .collect(),
    }
}
