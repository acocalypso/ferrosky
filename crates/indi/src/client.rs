// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shared access to one INDI control session.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep};

use crate::connection::{
    ParameterAction, TRANSPORT_PROPERTY_GRACE, TransportSettings, TransportWrite, plan_transport,
};
#[cfg(target_os = "linux")]
use crate::managed_session::ManagedSession;
use crate::property::{MemberValue, PropertyKey, PropertyStore};
use crate::recovery::{Generation, OperationError, RemoteSession};
use crate::session::PendingWrite;

const COMMAND_QUEUE: usize = 32;
/// How often to look for properties that a transport selection makes the driver define.
const DEFINITION_POLL: Duration = Duration::from_millis(50);
/// How long a device must define nothing new before its capabilities are read.
const DEFINITION_QUIET: Duration = Duration::from_millis(500);
/// Bound for waiting on a device that keeps defining properties.
const DEFINITION_LIMIT: Duration = Duration::from_secs(5);

type VectorLock = Arc<tokio::sync::Mutex<()>>;

/// Device properties and the connection generation they came from.
pub struct Snapshot {
    /// Generation to use for commands based on this snapshot.
    pub generation: Generation,
    /// Cached properties, optionally filtered by device.
    pub properties: PropertyStore,
}

/// A request to a shared INDI control connection failed.
#[derive(Debug, Error)]
pub enum ClientError {
    /// The connection worker is unavailable.
    #[error("the shared INDI control worker stopped")]
    Stopped,
    /// The command could not be applied on the active connection.
    #[error(transparent)]
    Operation(#[from] OperationError),
}

/// Cloneable connection handle for equipment sharing one INDI server.
///
/// The worker continuously applies ordered control traffic, also while drivers still owe a
/// reply. Snapshots read cached properties. Writes wait for each other only when they address
/// the same vector, so one slow device never delays another one.
#[derive(Clone)]
pub struct ControlClient {
    commands: mpsc::Sender<Command>,
    vectors: Arc<Mutex<HashMap<PropertyKey, VectorLock>>>,
    users: Arc<Mutex<HashMap<String, usize>>>,
}

/// One equipment slot's use of an INDI device.
///
/// A driver can serve several slots, for example a mount with a focuser or a camera with a
/// filter wheel. They share its `CONNECTION`, so only the last user may disconnect it.
pub(crate) struct DeviceUse {
    device: String,
    users: Arc<Mutex<HashMap<String, usize>>>,
}

impl DeviceUse {
    /// Ends this use and reports whether no other slot uses the device any more.
    pub(crate) fn release(self) -> bool {
        self.users
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.device)
            .is_none_or(|&count| count <= 1)
    }
}

impl Drop for DeviceUse {
    fn drop(&mut self) {
        let mut users = self.users.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = users.get_mut(&self.device) {
            *count -= 1;
            if *count == 0 {
                users.remove(&self.device);
            }
        }
    }
}

enum Command {
    Stop {
        reply: oneshot::Sender<()>,
    },
    Snapshot {
        device: Option<String>,
        reply: oneshot::Sender<Option<Snapshot>>,
    },
    Write {
        generation: Generation,
        key: PropertyKey,
        values: Vec<(String, MemberValue)>,
        timeout: Duration,
        reply: oneshot::Sender<Result<PendingWrite, OperationError>>,
    },
}

enum Backend {
    Remote(Box<RemoteSession>),
    #[cfg(target_os = "linux")]
    Managed(Box<ManagedSession>),
}

impl Backend {
    async fn next(&mut self) -> bool {
        match self {
            Self::Remote(session) => session.next_event().await.is_some(),
            #[cfg(target_os = "linux")]
            Self::Managed(session) => session.next_event().await.is_some(),
        }
    }

    fn properties(&self) -> Option<(Generation, &PropertyStore)> {
        match self {
            Self::Remote(session) => session.properties(),
            #[cfg(target_os = "linux")]
            Self::Managed(session) => session.properties(),
        }
    }

    async fn start_write(
        &mut self,
        generation: Generation,
        key: &PropertyKey,
        values: Vec<(String, MemberValue)>,
        timeout: Duration,
    ) -> Result<PendingWrite, OperationError> {
        match self {
            Self::Remote(session) => session.start_write(generation, key, values, timeout).await,
            #[cfg(target_os = "linux")]
            Self::Managed(session) => session.start_write(generation, key, values, timeout).await,
        }
    }

    #[cfg(target_os = "linux")]
    async fn stop(self) {
        match self {
            Self::Remote(mut session) => session.close(),
            Self::Managed(session) => {
                let _ = session.shutdown().await;
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn stop(self) -> std::future::Ready<()> {
        let Self::Remote(mut session) = self;
        session.close();
        std::future::ready(())
    }
}

impl ControlClient {
    /// Takes ownership of an open remote session and drives it with a Tokio task.
    ///
    /// Call from a Tokio runtime. The worker shuts down when the final handle is dropped.
    #[must_use]
    pub fn start(session: RemoteSession) -> Self {
        Self::launch(Backend::Remote(Box::new(session)))
    }

    /// Takes ownership of a ready local INDI server and its control connection.
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn start_managed(session: ManagedSession) -> Self {
        Self::launch(Backend::Managed(Box::new(session)))
    }

    fn launch(session: Backend) -> Self {
        let (commands, receiver) = mpsc::channel(COMMAND_QUEUE);
        tokio::spawn(run(session, receiver));
        Self {
            commands,
            vectors: Arc::default(),
            users: Arc::default(),
        }
    }

    /// Registers one more equipment slot that uses `device`.
    pub(crate) fn use_device(&self, device: &str) -> DeviceUse {
        *self
            .users
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(device.to_owned())
            .or_default() += 1;
        DeviceUse {
            device: device.to_owned(),
            users: self.users.clone(),
        }
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.commands.is_closed()
    }

    /// Stops the shared worker and waits for the managed process to be reaped if applicable.
    pub async fn stop(&self) -> Result<(), ClientError> {
        self.request(|reply| Command::Stop { reply }).await
    }

    /// Reads the current store, optionally filtering it to a single device.
    ///
    /// Returns none while the connection is recovering.
    pub async fn snapshot(&self, device: Option<&str>) -> Result<Option<Snapshot>, ClientError> {
        self.request(|reply| Command::Snapshot {
            device: device.map(str::to_owned),
            reply,
        })
        .await
    }

    /// Writes members only if the generation associated with the caller's snapshot is active.
    pub async fn write_property(
        &self,
        generation: Generation,
        key: PropertyKey,
        values: Vec<(String, MemberValue)>,
        timeout: Duration,
    ) -> Result<(), ClientError> {
        let vector = self
            .vectors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key.clone())
            .or_default()
            .clone();
        let _turn = vector.lock().await;
        let pending = self
            .request(|reply| Command::Write {
                generation,
                key,
                values,
                timeout,
                reply,
            })
            .await??;
        pending
            .await
            .map_err(|_| ClientError::Stopped)?
            .map_err(OperationError::Write)?;
        Ok(())
    }

    /// Configures a device's transport on the generation associated with the caller's snapshot.
    ///
    /// The driver must first advertise its connection properties. When selecting a new mode,
    /// waits for the live mode and parameter definitions before writing the parameters.
    pub async fn configure_transport(
        &self,
        generation: Generation,
        device: String,
        settings: TransportSettings,
        timeout: Duration,
    ) -> Result<(), ClientError> {
        let write = |write: TransportWrite| {
            let key = PropertyKey {
                device: device.clone(),
                name: write.property.to_owned(),
            };
            let values = write.values.into_iter().collect();
            self.write_property(generation, key, values, timeout)
        };
        let properties = self.properties_of(generation, &device).await?;
        let plan = plan_transport(&properties, &device, settings).map_err(OperationError::from)?;
        if let Some(mode) = plan.mode_write() {
            write(mode).await?;
        }
        let deadline = Instant::now() + TRANSPORT_PROPERTY_GRACE;
        loop {
            let properties = self.properties_of(generation, &device).await?;
            match plan
                .parameters(&properties, Instant::now() >= deadline)
                .map_err(OperationError::from)?
            {
                ParameterAction::Ready(writes) => {
                    for parameters in writes {
                        write(parameters).await?;
                    }
                    return Ok(());
                }
                ParameterAction::WaitFor(_) => sleep(DEFINITION_POLL).await,
            }
        }
    }

    /// Waits until a device has stopped defining properties.
    ///
    /// Drivers define their vectors one after another once they are connected. Capabilities are
    /// read once, so reading them at the first usable vector would miss the later ones.
    pub(crate) async fn settle(
        &self,
        generation: Generation,
        device: &str,
    ) -> Result<(), ClientError> {
        let limit = Instant::now() + DEFINITION_LIMIT;
        let mut known = Vec::new();
        let mut since = Instant::now();
        loop {
            let current: Vec<_> = self
                .properties_of(generation, device)
                .await?
                .iter()
                .map(|vector| (vector.key.name.clone(), vector.members.len()))
                .collect();
            if current != known {
                known = current;
                since = Instant::now();
            }
            if since.elapsed() >= DEFINITION_QUIET || Instant::now() >= limit {
                return Ok(());
            }
            sleep(DEFINITION_POLL).await;
        }
    }

    async fn properties_of(
        &self,
        generation: Generation,
        device: &str,
    ) -> Result<PropertyStore, ClientError> {
        let snapshot = self
            .snapshot(Some(device))
            .await?
            .ok_or(OperationError::Disconnected)?;
        if snapshot.generation != generation {
            return Err(OperationError::StaleGeneration.into());
        }
        Ok(snapshot.properties)
    }

    async fn request<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> Result<T, ClientError> {
        let (reply, receiver) = oneshot::channel();
        self.commands
            .send(command(reply))
            .await
            .map_err(|_| ClientError::Stopped)?;
        receiver.await.map_err(|_| ClientError::Stopped)
    }
}

async fn run(mut session: Backend, mut commands: mpsc::Receiver<Command>) {
    let stop = loop {
        let command = tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else { break None };
                command
            }
            online = session.next() => {
                if !online {
                    break None;
                }
                continue;
            }
        };
        match command {
            Command::Stop { reply } => break Some(reply),
            Command::Snapshot { device, reply } => {
                if !reply.is_closed() {
                    let snapshot = session.properties().map(|(generation, store)| Snapshot {
                        generation,
                        properties: device_snapshot(store, device.as_deref()),
                    });
                    let _ = reply.send(snapshot);
                }
            }
            Command::Write {
                generation,
                key,
                values,
                timeout,
                reply,
            } => {
                // Skip a command whose caller gave up while it was queued.
                if !reply.is_closed() {
                    let started = session.start_write(generation, &key, values, timeout).await;
                    let _ = reply.send(started);
                }
            }
        }
    };
    session.stop().await;
    if let Some(reply) = stop {
        let _ = reply.send(());
    }
}

fn device_snapshot(store: &PropertyStore, device: Option<&str>) -> PropertyStore {
    let mut snapshot = PropertyStore::new();
    for definition in store
        .iter()
        .filter(|vector| device.is_none_or(|device| vector.key.device == device))
    {
        snapshot.define(definition.clone());
    }
    snapshot
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt as _;
    use tokio::net::TcpListener;

    use super::*;
    use crate::transport::FrameReader;

    #[tokio::test]
    async fn waits_for_the_selected_transport_definition_before_writing_parameters() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let connect = RemoteSession::connect(address, 4096, Duration::from_secs(5));
        let (session, accepted) = tokio::join!(connect, listener.accept());
        let client = ControlClient::start(session.unwrap());
        let mut driver = FrameReader::new(accepted.unwrap().0, 4096);
        driver.next_frame().await.unwrap().unwrap();
        driver.stream_mut().write_all(br#"
            <defSwitchVector device="Mount" name="CONNECTION" perm="rw" rule="OneOfMany"><defSwitch name="CONNECT">Off</defSwitch><defSwitch name="DISCONNECT">On</defSwitch></defSwitchVector>
            <defSwitchVector device="Mount" name="CONNECTION_MODE" perm="rw" rule="OneOfMany"><defSwitch name="CONNECTION_SERIAL">On</defSwitch><defSwitch name="CONNECTION_TCP">Off</defSwitch></defSwitchVector>
        "#).await.unwrap();
        let generation = loop {
            let snapshot = client.snapshot(Some("Mount")).await.unwrap().unwrap();
            if snapshot.properties.iter().count() == 2 {
                break snapshot.generation;
            }
            sleep(Duration::from_millis(5)).await;
        };
        let configure = client.configure_transport(
            generation,
            "Mount".into(),
            TransportSettings::Tcp {
                host: "mount.local".into(),
                port: 7624,
            },
            Duration::from_secs(5),
        );
        let respond = async {
            let select = driver.next_frame().await.unwrap().unwrap();
            assert!(
                std::str::from_utf8(&select)
                    .unwrap()
                    .contains(r#"<oneSwitch name="CONNECTION_TCP">On</oneSwitch>"#)
            );
            driver.stream_mut().write_all(br#"
                <setSwitchVector device="Mount" name="CONNECTION_MODE" state="Ok"><oneSwitch name="CONNECTION_SERIAL">Off</oneSwitch><oneSwitch name="CONNECTION_TCP">On</oneSwitch></setSwitchVector>
            "#).await.unwrap();
            let early = tokio::time::timeout(DEFINITION_POLL * 3, driver.next_frame()).await;
            assert!(
                early.is_err(),
                "parameters were sent before their definition"
            );
            driver.stream_mut().write_all(br#"
                <defTextVector device="Mount" name="DEVICE_ADDRESS" perm="rw"><defText name="ADDRESS">old</defText><defText name="PORT">1</defText></defTextVector>
            "#).await.unwrap();
            let parameters = driver.next_frame().await.unwrap().unwrap();
            let parameters = std::str::from_utf8(&parameters).unwrap();
            assert!(parameters.contains(r#"<oneText name="ADDRESS">mount.local</oneText>"#));
            assert!(parameters.contains(r#"<oneText name="PORT">7624</oneText>"#));
            driver.stream_mut().write_all(br#"
                <setTextVector device="Mount" name="DEVICE_ADDRESS" state="Ok"><oneText name="ADDRESS">mount.local</oneText><oneText name="PORT">7624</oneText></setTextVector>
            "#).await.unwrap();
        };
        let (configured, ()) = tokio::join!(configure, respond);
        configured.unwrap();
        client.stop().await.unwrap();
    }
}
