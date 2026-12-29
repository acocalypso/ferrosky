// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Operations common to Alpaca device classes.

use crate::{
    image::Image,
    transport::{AlpacaClient, DeviceAddress, lost_reply, unsupported},
};
use ferrosky_ascom_model::AscomError;
use ferrosky_core::{
    error::{DeviceError, DeviceResult, ErrorKind},
    frame::FramePool,
};
use ferrosky_equipment::properties::{DeviceProperty, PropertyType};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// How often a request is sent when the server closes the connection without an answer.
const ATTEMPTS: u8 = 3;
/// Pause before the next attempt.
const PAUSE: Duration = Duration::from_millis(50);
/// How long a device may take to connect.
const CONNECT_LIMIT: Duration = Duration::from_secs(60);
/// How long the connection state may lag behind a finished change.
const SETTLE: Duration = Duration::from_secs(5);

/// The driver answered with an error number of its own (0x500 to 0xFFF).
fn driver_specific(error: &DeviceError) -> bool {
    error
        .source
        .as_deref()
        .and_then(|source| source.downcast_ref::<AscomError>())
        .is_some_and(|error| (0x500..=0xfff).contains(&error.raw()))
}

pub(crate) struct Device {
    client: AlpacaClient,
    address: DeviceAddress,
    cancel: CancellationToken,
    version: u16,
    /// Connected with `Connect()` instead of by writing `Connected`.
    platform7: bool,
    action_results: HashMap<String, String>,
}

impl Device {
    pub(crate) fn new(
        client: AlpacaClient,
        address: DeviceAddress,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            client,
            address,
            cancel,
            version: 0,
            platform7: false,
            action_results: HashMap::new(),
        }
    }

    /// The same device for commands beside a running one.
    pub(crate) fn twin(&self) -> Self {
        Self::new(
            self.client.clone(),
            self.address.clone(),
            self.cancel.clone(),
        )
    }

    /// `InterfaceVersion` of the driver, read while connecting; 0 when it does not tell.
    pub(crate) fn version(&self) -> u16 {
        self.version
    }

    pub(crate) async fn connect(&mut self, connected: bool) -> DeviceResult<()> {
        let cancel = if connected {
            self.cancel.clone()
        } else {
            CancellationToken::new()
        };
        if connected {
            self.version = self.interface_version(&cancel).await?;
            self.platform7 = self.version >= self.address.device_type.platform7_interface_version();
        }
        if self.platform7 {
            match self.change_connection(connected, &cancel).await {
                // The server claims the interface but lacks these members.
                Err(error) if unsupported(&error) => self.platform7 = false,
                result => return result,
            }
        }
        let args = [("Connected", if connected { "true" } else { "false" })];
        if connected {
            self.client
                .put_slow::<()>(&self.address, "connected", &args, &cancel)
                .await?;
        } else {
            self.client
                .put::<()>(&self.address, "connected", &args, &cancel)
                .await?;
        }
        // Some drivers acknowledge the write before finishing the transition.
        let limit = if connected { CONNECT_LIMIT } else { SETTLE };
        self.wait_until("connected", connected, limit, &cancel)
            .await?;
        if connected && self.version == 0 {
            // Some drivers answer only when connected.
            self.version = self.interface_version(&cancel).await?;
        }
        Ok(())
    }

    /// `Connect()` and `Disconnect()` of Platform 7, which return at once.
    async fn change_connection(
        &self,
        connected: bool,
        cancel: &CancellationToken,
    ) -> DeviceResult<()> {
        let (member, limit) = if connected {
            ("connect", CONNECT_LIMIT)
        } else {
            ("disconnect", SETTLE)
        };
        self.repeat(member, &[], false, cancel).await?;
        self.wait_until("connecting", false, limit, cancel).await?;
        self.wait_until("connected", connected, SETTLE, cancel)
            .await
    }

    async fn interface_version(&self, cancel: &CancellationToken) -> DeviceResult<u16> {
        match self.ask("interfaceversion", &[], cancel).await {
            Err(error)
                if matches!(
                    error.kind,
                    ErrorKind::Timeout | ErrorKind::Disconnected | ErrorKind::Cancelled
                ) =>
            {
                Err(error)
            }
            answer => Ok(answer.unwrap_or_default()),
        }
    }

    async fn wait_until(
        &self,
        member: &str,
        wanted: bool,
        limit: Duration,
        cancel: &CancellationToken,
    ) -> DeviceResult<()> {
        tokio::time::timeout(limit, async {
            while self.ask::<bool>(member, &[], cancel).await? != wanted {
                tokio::select! {
                    () = cancel.cancelled() => return Err(DeviceError::cancelled()),
                    () = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| DeviceError::new(ErrorKind::Timeout, "Alpaca connection did not settle"))?
    }

    pub(crate) async fn read<T: DeserializeOwned + Send + 'static>(
        &self,
        member: &str,
    ) -> DeviceResult<T> {
        self.read_with(member, &[]).await
    }

    pub(crate) async fn read_with<T: DeserializeOwned + Send + 'static>(
        &self,
        member: &str,
        params: &[(&str, &str)],
    ) -> DeviceResult<T> {
        self.ask(member, params, &self.cancel).await
    }

    async fn ask<T: DeserializeOwned + Send + 'static>(
        &self,
        member: &str,
        params: &[(&str, &str)],
        cancel: &CancellationToken,
    ) -> DeviceResult<T> {
        let mut attempt = 1;
        loop {
            let result = self.client.get(&self.address, member, params, cancel).await;
            match result {
                Err(error) if attempt < ATTEMPTS && lost_reply(&error) => {
                    tracing::debug!(member, attempt, "Alpaca reply lost, asking again");
                    attempt += 1;
                    tokio::time::sleep(PAUSE).await;
                }
                result => return result,
            }
        }
    }

    /// Read a value the device may not support. Older interface versions lack some members.
    pub(crate) async fn optional<T: DeserializeOwned + Send + 'static>(
        &self,
        member: &str,
    ) -> DeviceResult<Option<T>> {
        match self.read(member).await {
            Ok(value) => Ok(Some(value)),
            Err(error) if unsupported(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Read a value the device may not have yet: `InvalidOperation` and `ValueNotSet` (a mount
    /// before its first sync, an unset clock) and unimplemented members give `None`.
    pub(crate) async fn known<T: DeserializeOwned + Send + 'static>(
        &self,
        member: &str,
    ) -> DeviceResult<Option<T>> {
        match self.optional(member).await {
            Err(error) if error.kind == ErrorKind::Conflict => Ok(None),
            result => result,
        }
    }

    /// Read a coordinate the mount may not know yet: like [`Self::known`], and an error with a
    /// number of the driver's own gives `None` as well. The DWARFLAB Draco answers with one until
    /// it has solved an image of the sky. A lost connection stays an error.
    pub(crate) async fn coordinate(&self, member: &str) -> DeviceResult<Option<f64>> {
        match self.known(member).await {
            Err(error) if driver_specific(&error) => {
                tracing::debug!(member, %error, "the mount does not know its position");
                Ok(None)
            }
            result => result,
        }
    }

    /// Set a value or start a move to a fixed place. Sent again when the reply is lost, because
    /// doing it twice has the same result; see [`Self::write_once`] for everything else.
    pub(crate) async fn write(&self, member: &str, params: &[(&str, &str)]) -> DeviceResult<()> {
        self.repeat(member, params, false, &self.cancel).await
    }

    /// Like [`Self::write`] for a command the driver may finish before it answers.
    pub(crate) async fn write_slow(
        &self,
        member: &str,
        params: &[(&str, &str)],
    ) -> DeviceResult<()> {
        self.repeat(member, params, true, &self.cancel).await
    }

    /// [`Self::write_once`] for a command the driver may finish before it answers.
    pub(crate) async fn write_once_slow(
        &self,
        member: &str,
        params: &[(&str, &str)],
    ) -> DeviceResult<()> {
        self.client
            .put_slow(&self.address, member, params, &self.cancel)
            .await
    }

    /// Something that must not happen twice, such as a relative move.
    pub(crate) async fn write_once(
        &self,
        member: &str,
        params: &[(&str, &str)],
    ) -> DeviceResult<()> {
        self.client
            .put(&self.address, member, params, &self.cancel)
            .await
    }

    async fn repeat(
        &self,
        member: &str,
        params: &[(&str, &str)],
        slow: bool,
        cancel: &CancellationToken,
    ) -> DeviceResult<()> {
        let mut attempt = 1;
        loop {
            let result = if slow {
                self.client
                    .put_slow(&self.address, member, params, cancel)
                    .await
            } else {
                self.client.put(&self.address, member, params, cancel).await
            };
            match result {
                Err(error) if attempt < ATTEMPTS && lost_reply(&error) => {
                    tracing::debug!(member, attempt, "Alpaca reply lost, sending again");
                    attempt += 1;
                    tokio::time::sleep(PAUSE).await;
                }
                result => return result,
            }
        }
    }

    // Release or halt the physical device even if daemon shutdown has already been signalled.
    pub(crate) async fn finish(&self, member: &str, params: &[(&str, &str)]) -> DeviceResult<()> {
        self.repeat(member, params, false, &CancellationToken::new())
            .await
    }

    /// Try a halt command of a device at rest, because a driver tells only then whether it has it.
    pub(crate) async fn has_halt(&self, member: &str) -> bool {
        match self.finish(member, &[]).await {
            Err(error) => !unsupported(&error),
            Ok(()) => true,
        }
    }

    pub(crate) async fn image_array(
        &self,
        pool: &FramePool,
        max_samples: usize,
    ) -> DeviceResult<Image> {
        let image = || {
            self.client
                .image_array(&self.address, pool, max_samples, &self.cancel)
        };
        match image().await {
            Err(error) if lost_reply(&error) => image().await,
            result => result,
        }
    }

    async fn action_names(&self) -> DeviceResult<Vec<String>> {
        Ok(self.optional("supportedactions").await?.unwrap_or_default())
    }

    pub(crate) async fn properties(&self) -> DeviceResult<Vec<DeviceProperty>> {
        let mut properties = Vec::new();
        let mut seen = HashSet::new();
        for action in self.action_names().await? {
            let key = action.to_ascii_lowercase();
            if action.is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            let result = self.action_results.get(&key).cloned().unwrap_or_default();
            properties.push(DeviceProperty {
                name: format!("action.{key}"),
                label: action,
                ty: PropertyType::String,
                value: Value::String(result),
                writable: true,
                min: None,
                max: None,
                step: None,
                choices: None,
                unit: None,
            });
        }
        Ok(properties)
    }

    pub(crate) async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        if values.is_empty() {
            return Ok(());
        }
        let names = self.action_names().await?;
        let mut scheduled = HashSet::new();
        let actions = values
            .iter()
            .map(|(name, value)| {
                let action = name
                    .strip_prefix("action.")
                    .filter(|requested| !requested.is_empty())
                    .and_then(|requested| {
                        names
                            .iter()
                            .find(|name| name.eq_ignore_ascii_case(requested))
                    })
                    .ok_or_else(|| {
                        DeviceError::invalid(format!("unknown Alpaca property {name}"))
                    })?;
                let parameters = value.as_str().ok_or_else(|| {
                    DeviceError::invalid(format!("Alpaca action {action} requires a string"))
                })?;
                let key = action.to_ascii_lowercase();
                if !scheduled.insert(key.clone()) {
                    return Err(DeviceError::invalid(format!(
                        "duplicate Alpaca action {action}"
                    )));
                }
                Ok((key, action.as_str(), parameters))
            })
            .collect::<DeviceResult<Vec<_>>>()?;
        for (key, name, parameters) in actions {
            let result = self
                .client
                .put(
                    &self.address,
                    "action",
                    &[("Action", name), ("Parameters", parameters)],
                    &self.cancel,
                )
                .await?;
            self.action_results.insert(key, result);
        }
        Ok(())
    }
}
