// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ferrosky_ascom_model::DeviceType;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

use ferrosky_equipment::{DeviceProperty, GuideDirection, PropertyType};
use serde_json::{Map, Value};

use crate::{Array, ArrayData, ComDevice, ComValue};

/// How long a Platform 7 `Connect()` may stay busy.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `Disconnect()` may stay busy before the driver is released all the same; shorter
/// than the device manager's disconnect timeout.
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const CONNECTING_POLL: Duration = Duration::from_millis(100);

/// The member that opened the link to the hardware, and so has to close it.
#[derive(Clone, Copy)]
enum Session {
    Platform7,
    Connected,
    /// `IFocuserV1`.
    Link,
}

pub(super) struct Device {
    prog_id: String,
    kind: DeviceType,
    session: Option<Session>,
    pub(super) connect_timeout: Duration,
    action_results: HashMap<String, String>,
    pub(super) com: ComDevice,
}

impl Device {
    pub(super) fn new(prog_id: String, device_type: DeviceType) -> DeviceResult<Self> {
        Ok(Self {
            prog_id,
            kind: device_type,
            session: None,
            connect_timeout: CONNECT_TIMEOUT,
            action_results: HashMap::new(),
            com: ComDevice::deferred()?,
        })
    }

    /// Connect with `Connect()` and `Connecting` on Platform 7 interfaces, else by writing
    /// `Connected`. The waits are asynchronous, so the apartment keeps pumping messages.
    pub(super) async fn connect(&mut self) -> DeviceResult<()> {
        self.action_results.clear();
        self.com.ensure_active(self.prog_id.clone()).await?;
        // A driver without the property is a version 1 driver.
        let version = self.read_int("InterfaceVersion").await.unwrap_or(1);
        if version >= i32::from(self.kind.platform7_interface_version()) {
            // Recorded first: a cancelled or failed connect still has to be disconnected.
            self.session = Some(Session::Platform7);
            if supported(self.command("Connect", Vec::new()).await)?.is_some() {
                self.wait_connecting(self.connect_timeout).await?;
                return if self.read_bool("Connected").await? {
                    Ok(())
                } else {
                    Err(DeviceError::new(
                        ErrorKind::Driver,
                        "ASCOM driver did not connect",
                    ))
                };
            }
        }
        self.session = Some(Session::Connected);
        let result = self.com.set("Connected", ComValue::Bool(true)).await;
        match result {
            Err(error)
                if error.kind == ErrorKind::NotSupported && self.kind == DeviceType::Focuser =>
            {
                self.session = Some(Session::Link);
                self.com.set("Link", ComValue::Bool(true)).await
            }
            result => result,
        }
    }

    /// Close the link the way it was opened and release the driver object, also after an error.
    pub(super) async fn disconnect(&mut self) -> DeviceResult<()> {
        let result = match self.session.take() {
            None => Ok(()),
            Some(Session::Platform7) => {
                match supported(self.command("Disconnect", Vec::new()).await) {
                    Ok(Some(())) => self.wait_connecting(DISCONNECT_TIMEOUT).await,
                    Ok(None) => self.com.set("Connected", ComValue::Bool(false)).await,
                    Err(error) => Err(error),
                }
            }
            Some(Session::Connected) => self.com.set("Connected", ComValue::Bool(false)).await,
            Some(Session::Link) => self.com.set("Link", ComValue::Bool(false)).await,
        };
        let released = self.com.release().await;
        result.and(released)
    }

    async fn wait_connecting(&self, timeout: Duration) -> DeviceResult<()> {
        let started = tokio::time::Instant::now();
        while self.read_bool("Connecting").await? {
            if started.elapsed() >= timeout {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "ASCOM driver stayed in Connecting",
                ));
            }
            tokio::time::sleep(CONNECTING_POLL).await;
        }
        Ok(())
    }

    async fn action_names(&self) -> DeviceResult<Vec<String>> {
        Ok(supported(self.com.strings("SupportedActions").await)?.unwrap_or_default())
    }

    pub(super) async fn properties(&self) -> DeviceResult<Vec<DeviceProperty>> {
        let mut properties = Vec::new();
        let mut seen = HashSet::new();
        for action in self.action_names().await? {
            let key = action.to_ascii_lowercase();
            if action.is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            let value = self.action_results.get(&key).cloned().unwrap_or_default();
            properties.push(DeviceProperty {
                name: format!("action.{key}"),
                label: action,
                ty: PropertyType::String,
                value: Value::String(value),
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

    pub(super) async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        if values.is_empty() {
            return Ok(());
        }
        let names = self.action_names().await?;
        let mut seen = HashSet::new();
        let mut calls = Vec::new();
        for (key, value) in values {
            let name = key
                .strip_prefix("action.")
                .filter(|requested| !requested.is_empty())
                .and_then(|requested| {
                    names
                        .iter()
                        .find(|name| name.eq_ignore_ascii_case(requested))
                })
                .ok_or_else(|| DeviceError::invalid(format!("unknown ASCOM property {key}")))?;
            let Value::String(parameters) = value else {
                return Err(DeviceError::invalid(format!(
                    "ASCOM action {name} requires a string"
                )));
            };
            let key = name.to_ascii_lowercase();
            if !seen.insert(key.clone()) {
                return Err(DeviceError::invalid(format!(
                    "duplicate ASCOM action {name}"
                )));
            }
            calls.push((key, name, parameters));
        }
        for (key, name, parameters) in calls {
            let result = self
                .call_text(
                    "Action",
                    vec![ComValue::Text(name.clone()), ComValue::Text(parameters)],
                )
                .await?;
            self.action_results.insert(key, result);
        }
        Ok(())
    }

    pub(super) async fn command(
        &self,
        member: &'static str,
        args: Vec<ComValue>,
    ) -> DeviceResult<()> {
        self.com.call(member, args).await.map(|_| ())
    }

    pub(super) async fn read_int(&self, member: &'static str) -> DeviceResult<i32> {
        match self.com.get(member, Vec::new()).await? {
            ComValue::Short(value) => Ok(i32::from(value)),
            ComValue::Int(value) => Ok(value),
            ComValue::Long(value) => {
                i32::try_from(value).map_err(|_| wrong_type(member, "32-bit integer"))
            }
            ComValue::Unsigned(value) => {
                i32::try_from(value).map_err(|_| wrong_type(member, "32-bit integer"))
            }
            _ => Err(wrong_type(member, "integer")),
        }
    }

    pub(super) async fn read_uint(&self, member: &'static str) -> DeviceResult<u32> {
        match self.com.get(member, Vec::new()).await? {
            ComValue::Short(value) => {
                u32::try_from(value).map_err(|_| wrong_type(member, "unsigned integer"))
            }
            ComValue::Int(value) => {
                u32::try_from(value).map_err(|_| wrong_type(member, "unsigned integer"))
            }
            ComValue::Unsigned(value) => {
                u32::try_from(value).map_err(|_| wrong_type(member, "32-bit unsigned integer"))
            }
            _ => Err(wrong_type(member, "unsigned integer")),
        }
    }

    pub(super) async fn read_text(&self, member: &'static str) -> DeviceResult<String> {
        match self.com.get(member, Vec::new()).await? {
            ComValue::Text(value) => Ok(value),
            _ => Err(wrong_type(member, "string")),
        }
    }

    pub(super) async fn call_text(
        &self,
        member: &'static str,
        args: Vec<ComValue>,
    ) -> DeviceResult<String> {
        match self.com.call(member, args).await? {
            ComValue::Text(value) => Ok(value),
            _ => Err(wrong_type(member, "string")),
        }
    }

    pub(super) async fn call_float(
        &self,
        member: &'static str,
        args: Vec<ComValue>,
    ) -> DeviceResult<f64> {
        float_result(&self.com.call(member, args).await?, member)
    }

    pub(super) async fn call_bool(
        &self,
        member: &'static str,
        args: Vec<ComValue>,
    ) -> DeviceResult<bool> {
        bool_result(&self.com.call(member, args).await?, member)
    }

    pub(super) async fn read_list(&self, member: &'static str) -> DeviceResult<ArrayData> {
        match self.com.get(member, Vec::new()).await? {
            ComValue::Array(Array { dimensions, data }) if dimensions.len() == 1 => Ok(data),
            _ => Err(wrong_type(member, "one-dimensional array")),
        }
    }

    pub(super) async fn read_bool(&self, member: &'static str) -> DeviceResult<bool> {
        bool_result(&self.com.get(member, Vec::new()).await?, member)
    }

    pub(super) async fn read_float(&self, member: &'static str) -> DeviceResult<f64> {
        float_result(&self.com.get(member, Vec::new()).await?, member)
    }
}

fn bool_result(value: &ComValue, member: &str) -> DeviceResult<bool> {
    match value {
        ComValue::Bool(value) => Ok(*value),
        _ => Err(wrong_type(member, "boolean")),
    }
}

fn float_result(value: &ComValue, member: &str) -> DeviceResult<f64> {
    match value {
        ComValue::Float(value) => Ok(*value),
        ComValue::Short(value) => Ok(f64::from(*value)),
        ComValue::Int(value) => Ok(f64::from(*value)),
        _ => Err(wrong_type(member, "number")),
    }
}

pub(super) fn wrong_type(member: &str, expected: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Driver,
        format!("ASCOM property {member} did not return a {expected}"),
    )
}

pub(super) fn supported<T>(result: DeviceResult<T>) -> DeviceResult<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind == ErrorKind::NotSupported => Ok(None),
        Err(error) => Err(error),
    }
}

/// Like [`supported`], for values a device may not have yet (`InvalidOperation`, `ValueNotSet`),
/// such as the position of a mount before its first sync.
pub(super) fn known<T>(result: DeviceResult<T>) -> DeviceResult<Option<T>> {
    match supported(result) {
        Err(error) if error.kind == ErrorKind::Conflict => Ok(None),
        result => result,
    }
}

pub(super) async fn guide_command(
    device: &Device,
    direction: GuideDirection,
    duration: Duration,
) -> DeviceResult<()> {
    let direction = ComValue::Int(match direction {
        GuideDirection::North => 0,
        GuideDirection::South => 1,
        GuideDirection::East => 2,
        GuideDirection::West => 3,
    });
    let milliseconds = i32::try_from(duration.as_millis())
        .map_err(|_| DeviceError::invalid("ASCOM guide pulse duration exceeds i32 milliseconds"))?;
    device
        .command("PulseGuide", vec![direction, ComValue::Int(milliseconds)])
        .await?;
    // Several ASCOM drivers return before completing guide pulses.
    let started = tokio::time::Instant::now();
    while supported(device.read_bool("IsPulseGuiding").await)?.unwrap_or(false) {
        if started.elapsed() > duration + Duration::from_secs(5) {
            return Err(DeviceError::new(
                ErrorKind::Timeout,
                "ASCOM guide pulse did not finish",
            ));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
