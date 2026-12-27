// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/INDIClient.cs

//! Recovery of a private Linux INDI server and its shared control session.

use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use thiserror::Error;
use tokio::time::Instant;

use crate::managed::{DriverAction, DriverCommandError, ServerConfig};
use crate::session::ConnectError;

const MAX_RECOVERIES: usize = 3;
const RECOVERY_WINDOW: Duration = Duration::from_secs(600);

/// Failure to make the owned process and its requested drivers ready.
#[derive(Debug, Error)]
pub enum ManagedSessionError {
    /// A configured driver cannot be passed to the command FIFO.
    #[error(transparent)]
    InvalidDriver(#[from] DriverCommandError),
    /// The startup limits must be positive.
    #[error("managed INDI frame limit and timeout must be positive")]
    InvalidLimits,
    /// The configured loopback port could not be bound before starting the process.
    #[error("managed INDI port {address} is unavailable: {source}")]
    Port {
        /// Loopback endpoint used for the owned server.
        address: SocketAddr,
        /// Bind failure.
        source: io::Error,
    },
    /// The owned process or the driver command channel failed.
    #[cfg(target_os = "linux")]
    #[error(transparent)]
    Process(#[from] crate::managed::ManagedServerError),
    /// The owned server's control connection did not become ready.
    #[error(transparent)]
    Connection(#[from] ConnectError),
    /// The owned server did not exit in time.
    #[error("timed out reaping the managed INDI server")]
    ShutdownTimeout,
}

struct Plan {
    server: ServerConfig,
    drivers: Vec<String>,
    max_frame_bytes: usize,
    timeout: Duration,
}

impl Plan {
    fn new(
        server: ServerConfig,
        drivers: Vec<String>,
        max_frame_bytes: usize,
        timeout: Duration,
    ) -> Result<Self, ManagedSessionError> {
        if max_frame_bytes == 0 || timeout.is_zero() {
            return Err(ManagedSessionError::InvalidLimits);
        }
        let mut seen = BTreeSet::new();
        let drivers = drivers
            .into_iter()
            .filter(|driver| seen.insert(driver.clone()))
            .collect::<Vec<_>>();
        for driver in &drivers {
            DriverAction::Start.command(driver)?;
        }
        Ok(Self {
            server,
            drivers,
            max_frame_bytes,
            timeout,
        })
    }

    fn address(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.server.port.get()))
    }
}

#[cfg(target_os = "linux")]
pub use linux::ManagedSession;

#[cfg(target_os = "linux")]
mod linux {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;

    use tokio::net::{TcpSocket, TcpStream};
    use tokio::time::{sleep, timeout};

    use crate::discovery::device_for_driver;
    use crate::managed::{DriverAction, ManagedServer, ManagedServerError};
    use crate::property::{MemberValue, PropertyKey, PropertyStore};
    use crate::recovery::{Generation, OperationError, RecoveryEvent};
    use crate::session::{ControlSession, DriverDiscoveryError, PendingWrite};
    use crate::transport::ReceiveError;

    use super::{
        ConnectError, Duration, Instant, MAX_RECOVERIES, ManagedSessionError, Plan, ServerConfig,
        VecDeque, admit_recovery, io,
    };

    const MAX_CONNECT_ATTEMPTS: u32 = 10;
    const CONNECT_RETRY_STEP: Duration = Duration::from_millis(100);

    struct Active {
        control: ControlSession<TcpStream>,
        server: ManagedServer,
    }

    type Opening = Pin<Box<dyn Future<Output = Result<Active, ManagedSessionError>> + Send>>;

    /// Owns both the managed INDI process and the control session.
    ///
    /// Drive recovery with [`Self::next_event`]. The property store becomes unavailable as soon
    /// as the process or control connection is lost. A new generation is published only after
    /// the requested drivers had time to reappear. Equipment must be explicitly reconnected by its caller.
    pub struct ManagedSession {
        plan: Arc<Plan>,
        active: Option<Active>,
        opening: Option<Opening>,
        generation: Generation,
        recoveries: VecDeque<Instant>,
    }

    impl ManagedSession {
        /// Starts a private Linux server and gives the requested drivers time to advertise themselves.
        ///
        /// The timeout applies to opening the socket and separately to the discovery of all drivers.
        /// A driver without an attached device advertises nothing; the session starts without it.
        pub async fn start(
            config: ServerConfig,
            drivers: Vec<String>,
            max_frame_bytes: usize,
            timeout: Duration,
        ) -> Result<Self, ManagedSessionError> {
            let plan = Arc::new(Plan::new(config, drivers, max_frame_bytes, timeout)?);
            let active = open_new(&plan).await?;
            Ok(Self {
                plan,
                active: Some(active),
                opening: None,
                generation: Generation(1),
                recoveries: VecDeque::with_capacity(MAX_RECOVERIES),
            })
        }

        /// Observes process exit or control traffic and drives bounded recovery.
        ///
        /// Cancelling this call preserves the recovery in progress.
        pub async fn next_event(&mut self) -> Option<RecoveryEvent> {
            if let Some(active) = &mut self.active {
                let error = tokio::select! {
                    biased;
                    exit = active.server.wait() => {
                    let error = match exit {
                        Ok(status) => ManagedServerError::Exited(status),
                        Err(error) => error,
                    };
                        Some(ReceiveError::Io(io::Error::other(error)))
                    }
                    event = active.control.next_event() => match event {
                        Ok(Some(event)) => return Some(RecoveryEvent::Control { generation: self.generation, event }),
                        Ok(None) => None,
                        Err(error) => Some(error),
                    }
                };
                let Active { control, server } = self.active.take()?;
                drop(control);
                let recovering = admit_recovery(&mut self.recoveries, Instant::now());
                if recovering {
                    let plan = self.plan.clone();
                    self.opening = Some(Box::pin(async move { recover(server, &plan).await }));
                }
                return Some(RecoveryEvent::Lost {
                    generation: self.generation,
                    error,
                    recovering,
                });
            }

            let result = self.opening.as_mut()?.await;
            self.opening = None;
            match result {
                Ok(active) => {
                    self.generation.0 += 1;
                    self.active = Some(active);
                    Some(RecoveryEvent::Restored(self.generation))
                }
                Err(error) => Some(RecoveryEvent::RecoveryFailed(ConnectError::Io(
                    io::Error::other(error),
                ))),
            }
        }

        /// Returns the active generation and its property store if ready.
        #[must_use]
        pub fn properties(&self) -> Option<(Generation, &PropertyStore)> {
            self.active
                .as_ref()
                .filter(|active| active.control.is_open())
                .map(|active| (self.generation, active.control.properties()))
        }

        /// Sends a write only on the generation the caller is using, without awaiting its reply.
        ///
        /// Keep driving [`Self::next_event`] to resolve the reply.
        pub(crate) async fn start_write(
            &mut self,
            generation: Generation,
            key: &PropertyKey,
            values: Vec<(String, MemberValue)>,
            timeout: Duration,
        ) -> Result<PendingWrite, OperationError> {
            Ok(self
                .current(generation)?
                .start_write(key, values, timeout)
                .await?)
        }

        /// Cancels recovery or closes the active control connection and reaps the owned process.
        pub async fn shutdown(mut self) -> Result<(), ManagedSessionError> {
            self.opening = None;
            if let Some(Active { control, server }) = self.active.take() {
                drop(control);
                stop_owned(server, self.plan.timeout).await?;
            }
            Ok(())
        }

        fn current(
            &mut self,
            generation: Generation,
        ) -> Result<&mut ControlSession<TcpStream>, OperationError> {
            if generation != self.generation {
                return Err(OperationError::StaleGeneration);
            }
            self.active
                .as_mut()
                .filter(|active| active.control.is_open())
                .map(|active| &mut active.control)
                .ok_or(OperationError::Disconnected)
        }
    }

    async fn recover(
        mut server: ManagedServer,
        plan: &Plan,
    ) -> Result<Active, ManagedSessionError> {
        // A live server still owns its drivers. Reconnect without queuing duplicate starts.
        if server.try_wait()?.is_none()
            && let Ok(control) = connect_ready(&mut server, plan).await
        {
            return Ok(Active { control, server });
        }
        stop_owned(server, plan.timeout).await?;
        open_new(plan).await
    }

    async fn open_new(plan: &Plan) -> Result<Active, ManagedSessionError> {
        let address = plan.address();
        // Reject a port already held by another instance before starting the child.
        TcpSocket::new_v4()
            .and_then(|socket| {
                socket.set_reuseaddr(true)?;
                socket.bind(address)
            })
            .map_err(|source| ManagedSessionError::Port { address, source })?;
        let mut server = ManagedServer::start(&plan.server).await?;
        match connect_ready(&mut server, plan).await {
            Ok(control) => Ok(Active { control, server }),
            Err(error) => {
                stop_owned(server, plan.timeout).await?;
                Err(error)
            }
        }
    }

    async fn stop_owned(server: ManagedServer, limit: Duration) -> Result<(), ManagedSessionError> {
        timeout(limit, server.shutdown())
            .await
            .map_err(|_| ManagedSessionError::ShutdownTimeout)??;
        Ok(())
    }

    async fn connect_ready(
        server: &mut ManagedServer,
        plan: &Plan,
    ) -> Result<ControlSession<TcpStream>, ManagedSessionError> {
        let mut control = timeout(plan.timeout, wait_for_control_socket(server, plan))
            .await
            .map_err(|_| ConnectError::Timeout)??;
        for driver in &plan.drivers {
            if device_for_driver(control.properties(), driver).is_none() {
                server
                    .send(DriverAction::Start, driver, plan.timeout)
                    .await?;
            }
        }
        // Most camera drivers advertise nothing while their camera is not attached. Such a
        // driver must not take the others down.
        let deadline = Instant::now() + plan.timeout;
        for driver in &plan.drivers {
            let left = deadline.saturating_duration_since(Instant::now());
            match server.load_driver(&mut control, driver, left).await {
                Err(ManagedServerError::Discovery(DriverDiscoveryError::Timeout)) => {
                    tracing::warn!(driver, "the INDI driver found no device");
                }
                result => {
                    result?;
                }
            }
        }
        if let Some(status) = server.try_wait()? {
            return Err(ManagedServerError::Exited(status).into());
        }
        Ok(control)
    }

    async fn wait_for_control_socket(
        server: &mut ManagedServer,
        plan: &Plan,
    ) -> Result<ControlSession<TcpStream>, ManagedSessionError> {
        for attempt in 1..=MAX_CONNECT_ATTEMPTS {
            let connection = tokio::select! {
                biased;
                exit = server.wait() => return Err(ManagedServerError::Exited(exit?).into()),
                result = ControlSession::connect(plan.address(), plan.max_frame_bytes, plan.timeout) => result,
            };
            match connection {
                Ok(control) => return Ok(control),
                Err(error) if attempt == MAX_CONNECT_ATTEMPTS => return Err(error.into()),
                Err(_) => sleep(CONNECT_RETRY_STEP * attempt).await,
            }
        }
        Err(ConnectError::Timeout.into())
    }
}

fn admit_recovery(history: &mut VecDeque<Instant>, now: Instant) -> bool {
    while history
        .front()
        .is_some_and(|old| now.duration_since(*old) > RECOVERY_WINDOW)
    {
        history.pop_front();
    }
    if history.len() >= MAX_RECOVERIES {
        return false;
    }
    history.push_back(now);
    true
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use super::*;

    fn config() -> ServerConfig {
        ServerConfig::new("test-instance".into(), NonZeroU16::new(7624).unwrap())
    }

    #[test]
    fn restart_plan_restores_distinct_drivers_on_loopback() {
        let plan = Plan::new(
            config(),
            ["indi_wheel", "indi_camera", "indi_wheel"]
                .map(str::to_owned)
                .to_vec(),
            1024,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(
            plan.address(),
            "127.0.0.1:7624".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            plan.drivers.iter().map(String::as_str).collect::<Vec<_>>(),
            ["indi_wheel", "indi_camera"]
        );
        assert_eq!(plan.max_frame_bytes, 1024);
        assert_eq!(plan.timeout, Duration::from_secs(5));
    }

    #[test]
    fn validates_commands_and_limits_before_starting() {
        assert!(matches!(
            Plan::new(
                config(),
                vec!["bad\nstop driver".into()],
                1024,
                Duration::from_secs(1)
            ),
            Err(ManagedSessionError::InvalidDriver(
                DriverCommandError::InvalidDriver
            ))
        ));
        assert!(matches!(
            Plan::new(config(), Vec::new(), 0, Duration::from_secs(1)),
            Err(ManagedSessionError::InvalidLimits)
        ));
    }

    #[test]
    fn limits_restarts_per_rolling_window() {
        let start = Instant::now();
        let mut history = VecDeque::new();
        for index in 0..3 {
            assert!(admit_recovery(
                &mut history,
                start + Duration::from_secs(index)
            ));
        }
        assert!(!admit_recovery(&mut history, start + RECOVERY_WINDOW));
        assert!(admit_recovery(
            &mut history,
            start + RECOVERY_WINDOW + Duration::from_millis(1)
        ));
        assert_eq!(history.len(), MAX_RECOVERIES);
    }
}
